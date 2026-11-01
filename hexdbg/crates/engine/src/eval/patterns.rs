//! Patterns after `is` (C# §11, §12.12.12) and `switch` expressions (§12.11), 2026-10-25.
//!
//! **Two halves, as the compiler has them.** A pattern is first *bound* against the static
//! type of what it tests ([`bind`]): its constants are read and converted to that type
//! (CS0029, CS0031, CS0266, CS0664, CS0037 where they do not convert), its types resolved
//! and checked for a value that could ever pass (CS8121, CS8116), its members looked up
//! (CS0117). Only then is it *matched* against the value ([`matches`]), which reads and
//! compares and runs nothing but the getters a property pattern names -- interpreted, as
//! every getter is. Binding before matching is what makes `x is 1 or "a"` a refusal on an
//! `int` even when the `1` matches, exactly as it fails to compile.
//!
//! **The static type is the declared one.** An `object` local holding 42 is an `object`, so
//! `boxed is string s` is `false` rather than CS8121; the declared type is the slot's
//! (`binder::declared_type`). Where nothing declares it -- a lambda's parameter, a bare
//! call -- the value's own type stands in and no static refusal is made from it.
//!
//! **A declared variable** (`o is string s && s.Length > 2`) is in scope for the rest of the
//! expression and readable only where C# calls it definitely assigned: [`check`] runs C#'s
//! definite-assignment rules (§9.4.4, with C# 10's `== true`) over the whole expression
//! before anything is evaluated, and refuses a use C# refuses (CS0165, CS0841, CS0128,
//! CS0136, CS8780). At evaluation the variable is bound when its pattern matches, in a scope
//! keyed by the expression's text like the lambda scope, and read as a lambda's parameter
//! is ([`super::LambdaLeaves`]). The fold still types the right side of a short-circuited
//! `&&` and both branches of a `?:`; a variable that path reaches unassigned answers
//! [`PrimError::Unassigned`], which the fold treats as the value it was not going to use.
//!
//! **What never matches** is refused as the compiler refuses it (CS8518, and CS8510 for a
//! `switch` arm the arms before it cover), by a small value-set analysis over constants,
//! relational patterns and null for every primitive, enum and `string`; a type test is
//! modelled only as "every non-null value" when the static type converts to it, and as
//! unknown otherwise, so the analysis refuses only what it proves.

use std::cell::RefCell;
use std::collections::BTreeSet;

use csharp_expr::ast::{BinaryOp, Designation, Expr, ExprKind, InterpolationPart, Literal, Pattern, PatternKind, SwitchArm, TypeNamePart, TypeRef, TypeRefKind};
use csharp_expr::span::Span;
use csharp_expr::token::RealKind;
use icordebug::*;

use super::binder;
use super::fold::{self, FoldError, FoldResult, Leaves};
use super::memory::DebuggeeMemory;
use super::primitive::{self, CsType, CsValue, Operand, PrimError};
use super::{instantiate, DebuggeeLeaves, LambdaArg, LambdaLeaves, Step, TypePrefix};
use crate::frames::{self, FrameInfo};
use crate::module::Modules;
use crate::types;
use crate::values;
use crate::{Error, Result};

// =========================================================================================
// The compiler's sentences, verbatim (each read off a .NET 10 build, 2026-10-25)
// =========================================================================================

const CS8117: &str = "Invalid operand for pattern match; value required, but found '<null>'.";
const CS8505: &str = "A default literal 'default' is not valid as a pattern. Use another literal (e.g. '0' or 'null') as appropriate. To match everything, use a discard pattern '_'.";
const CS8506: &str = "No best type was found for the switch expression.";
const CS8510: &str = "The pattern is unreachable. It has already been handled by a previous arm of the switch expression or it is impossible to match.";
const CS8780: &str = "A variable may not be declared within a 'not' or 'or' pattern.";
const CS8782: &str = "Relational patterns may not be used for a floating-point NaN.";
/// `SwitchExpressionException`'s own message: no arm matched (a throw, not a refusal).
const NO_ARM: &str = "Non-exhaustive switch expression failed to match its input.";
/// What the compiler's lowering throws when no arm matches (it emits
/// `ThrowHelper.ThrowSwitchExpressionException`, or `new SwitchExpressionException(input)`,
/// wherever the type exists, which is every .NET this debugger attaches to).
const NO_ARM_TYPE: &str = "System.Runtime.CompilerServices.SwitchExpressionException";

fn msg(text: String) -> Error {
    Error::Message(text)
}
fn cs8121(s: &Static, t: &Static) -> Error {
    msg(format!("An expression of type '{}' cannot be handled by a pattern of type '{}'.", s.short(), t.short()))
}
fn cs8518(s: &Static) -> Error {
    msg(format!("An expression of type '{}' can never match the provided pattern.", s.short()))
}
fn cs8781(name: &str) -> Error {
    msg(format!("Relational patterns may not be used for a value of type '{name}'."))
}
fn cs9135(s: &Static) -> Error {
    msg(format!("A constant value of type '{}' is expected", s.short()))
}
fn cs0037(s: &Static) -> Error {
    msg(format!("Cannot convert null to '{}' because it is a non-nullable value type", s.short()))
}
fn cs0029(from: &str, to: &str) -> Error {
    msg(format!("Cannot implicitly convert type '{from}' to '{to}'"))
}
fn cs0266(from: &str, to: &str) -> Error {
    msg(format!("Cannot implicitly convert type '{from}' to '{to}'. An explicit conversion exists (are you missing a cast?)"))
}
fn cs8116(t: &str, u: &str) -> Error {
    msg(format!("It is not legal to use nullable type '{t}' in a pattern; use the underlying type '{u}' instead."))
}
fn cs0117(owner: &str, name: &str) -> Error {
    msg(format!("'{owner}' does not contain a definition for '{name}'"))
}

/// What a refusal of an unbuilt shape leads with.
fn not_built(quoted: &str, why: &str) -> Error {
    Error::Unsupported(format!("'{quoted}' is not evaluated: {why}"))
}

// =========================================================================================
// Static types
// =========================================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Prim(CsType),
    /// An enum, by its underlying type.
    Enum(CsType),
    Nullable,
    Object,
    /// `System.ValueType`, `System.Enum`.
    ValueBase,
    Interface,
    Class { sealed: bool },
    Struct,
    Array,
    /// Nothing declares it: the value's own type stands in, and nothing static is refused.
    Unknown,
}

#[derive(Clone)]
pub(super) struct Static {
    /// The C# name, as the rest of the engine spells it (`VSCodeTestEvaluate.test_parent`).
    name: String,
    ty: Option<ComPtr<ICorDebugType>>,
    kind: Kind,
    /// `T` of a `T?`.
    inner: Option<Box<Static>>,
}

fn cs_of_keyword(keyword: &str) -> Option<CsType> {
    Some(match keyword {
        "bool" => CsType::Bool,
        "char" => CsType::Char,
        "sbyte" => CsType::SByte,
        "byte" => CsType::Byte,
        "short" => CsType::Short,
        "ushort" => CsType::UShort,
        "int" => CsType::Int,
        "uint" => CsType::UInt,
        "long" => CsType::Long,
        "ulong" => CsType::ULong,
        "float" => CsType::Float,
        "double" => CsType::Double,
        "decimal" => CsType::Decimal,
        "string" => CsType::String,
        _ => return None,
    })
}

impl Static {
    fn of_type(ty: &ComPtr<ICorDebugType>, modules: &Modules) -> Static {
        let name = types::type_name(ty, modules).unwrap_or_else(|_| "?".to_string());
        let (kind, inner) = classify(ty, modules);
        Static { name, ty: Some(ty.clone()), kind, inner }
    }

    fn of_prim(t: CsType, modules: &Modules) -> Static {
        Static { name: t.name().to_string(), ty: binder::named_type_public(t.name(), modules), kind: Kind::Prim(t), inner: None }
    }

    /// A value's own type, standing in where nothing declares one.
    fn standing_in(ty: Option<&ComPtr<ICorDebugType>>, name: &str, modules: &Modules) -> Static {
        let mut s = match ty {
            Some(t) => Static::of_type(t, modules),
            None => Static { name: name.to_string(), ty: None, kind: Kind::Unknown, inner: None },
        };
        s.kind = Kind::Unknown;
        s.inner = None;
        s
    }

    /// Roslyn's minimal spelling, as its pattern diagnostics print it: the namespace off.
    fn short(&self) -> String {
        short_name(&self.name)
    }

    /// Whether `null` is a value of the type.
    fn nullable(&self) -> bool {
        !matches!(self.kind, Kind::Prim(t) if t != CsType::String) && !matches!(self.kind, Kind::Enum(_) | Kind::Struct)
    }

    /// The type a non-null value has: `T` for a `T?`.
    fn value(&self) -> &Static {
        match (&self.kind, &self.inner) {
            (Kind::Nullable, Some(inner)) => inner,
            _ => self,
        }
    }
}

fn short_name(name: &str) -> String {
    let (head, tail) = match name.find('<') {
        Some(i) => (&name[..i], &name[i..]),
        None => (name, ""),
    };
    format!("{}{}", head.rsplit('.').next().unwrap_or(head), tail)
}

fn classify(ty: &ComPtr<ICorDebugType>, modules: &Modules) -> (Kind, Option<Box<Static>>) {
    let mut et = 0u32;
    if com_call!(ty, GetType, &mut et).is_err() {
        return (Kind::Unknown, None);
    }
    match et {
        ELEMENT_TYPE_OBJECT => (Kind::Object, None),
        ELEMENT_TYPE_STRING => (Kind::Prim(CsType::String), None),
        ELEMENT_TYPE_SZARRAY | ELEMENT_TYPE_ARRAY => (Kind::Array, None),
        ELEMENT_TYPE_CLASS | ELEMENT_TYPE_VALUETYPE => {
            let Ok(class) = com_get!(ty, GetClass => ICorDebugClass) else { return (Kind::Unknown, None) };
            let Ok((module, td)) = modules.for_class(&class) else { return (Kind::Unknown, None) };
            let full = module.metadata.type_def_full_name(td).unwrap_or_default();
            if let Some(k) = types::primitive_element_type(&full).and_then(types::keyword).and_then(cs_of_keyword) {
                return (Kind::Prim(k), None);
            }
            match full.as_str() {
                "System.Object" => (Kind::Object, None),
                "System.String" => (Kind::Prim(CsType::String), None),
                "System.Decimal" => (Kind::Prim(CsType::Decimal), None),
                "System.ValueType" | "System.Enum" => (Kind::ValueBase, None),
                "System.Nullable`1" => {
                    let inner = com_get!(ty, GetFirstTypeParameter => ICorDebugType).ok().map(|t| Box::new(Static::of_type(&t, modules)));
                    (Kind::Nullable, inner)
                }
                _ => {
                    if values::is_enum(module, td).unwrap_or(false) {
                        let u = values::enum_underlying(module, td).and_then(types::keyword).and_then(cs_of_keyword).unwrap_or(CsType::Int);
                        return (Kind::Enum(u), None);
                    }
                    let flags = module.metadata.type_def_props(td).map(|p| p.flags).unwrap_or(0) as u32;
                    if flags & tdInterface as u32 != 0 {
                        (Kind::Interface, None)
                    } else if et == ELEMENT_TYPE_VALUETYPE {
                        (Kind::Struct, None)
                    } else {
                        (Kind::Class { sealed: flags & tdSealed as u32 != 0 }, None)
                    }
                }
            }
        }
        other => match types::keyword(other).and_then(cs_of_keyword) {
            Some(k) => (Kind::Prim(k), None),
            None => (Kind::Unknown, None),
        },
    }
}

/// Whether every value of `from` is a `to` by an identity, reference or boxing conversion;
/// `None` where the walk cannot say.
fn converts(from: &Static, to: &Static, cx: &Ctx) -> Option<bool> {
    let (Some(f), Some(t)) = (&from.ty, &to.ty) else { return None };
    if from.name == to.name {
        return Some(true);
    }
    let mut memory = DebuggeeMemory::new(cx.modules, Some(&cx.frame.frame));
    memory.is_instance_of(f, t).ok()
}

/// CS8121's question: could a value of static type `s` ever be a `t`?
fn may_match(s: &Static, t: &Static, cx: &Ctx) -> bool {
    let s = s.value();
    if matches!(s.kind, Kind::Unknown | Kind::Object) || matches!(t.kind, Kind::Object | Kind::Unknown) {
        return true;
    }
    match (converts(s, t, cx), converts(t, s, cx)) {
        (Some(true), _) | (_, Some(true)) => return true,
        (None, _) | (_, None) => return true,
        _ => {}
    }
    let value_kind = |k: Kind| matches!(k, Kind::Prim(p) if p != CsType::String) || matches!(k, Kind::Enum(_) | Kind::Struct | Kind::Nullable);
    match (s.kind, t.kind) {
        (Kind::Interface, Kind::Interface | Kind::Class { sealed: false }) | (Kind::Class { sealed: false }, Kind::Interface) => true,
        (Kind::ValueBase, k) => value_kind(k) || k == Kind::ValueBase,
        _ => false,
    }
}

/// The type a local or a parameter of the frame is *declared* as, from its signature: the
/// local's LocalVarSig slot (the PDB names the slot), a local a lambda captured by its field
/// in the display class the method holds, a parameter by the method signature. A by-ref's
/// is its referent's. `None` where the frame is not a method's own (a display's scope, an
/// awaiting caller) or nothing declares the name.
///
/// `ICorDebugValue2::GetExactType` will not do: on a reference it answers the type of the
/// object it points at, so an `object` local holding 42 reads as an `int` and a `test_parent`
/// holding a `test_child` as the child -- measured, 2026-10-25, which is how CS8121 was being
/// refused for `boxed is string s`.
pub(super) fn declared_slot_type(name: &str, frame: &FrameInfo, modules: &Modules) -> Option<ComPtr<ICorDebugType>> {
    if frame.scope.is_some() || frame.logical.is_some() {
        return None;
    }
    let module = modules.get(frame.module?)?;
    let function = frame.function.as_ref()?;
    let (class_inst, method_inst) = instantiate::frame_type_parameters(frame, modules).ok()?;
    let read = |blob: &[u8], pos: &mut usize| instantiate::type_from_sig(module, blob, pos, &class_inst, &method_inst, modules).ok();
    let unref = |ty: ComPtr<ICorDebugType>| -> Option<ComPtr<ICorDebugType>> {
        let mut et = 0u32;
        com_call!(ty, GetType, &mut et).ok()?;
        if et == ELEMENT_TYPE_BYREF {
            com_get!(ty, GetFirstTypeParameter => ICorDebugType).ok()
        } else {
            Some(ty)
        }
    };
    if let Some(pdb) = &module.pdb {
        let locals = pdb.locals_at(frame.method_token, frame.ip);
        let local_type = |slot: u32| -> Option<ComPtr<ICorDebugType>> {
            let mut token = 0u32;
            com_call!(function, GetLocalVarSigToken, &mut token).ok()?;
            let blob = module.metadata.sig_from_token(token).ok()?;
            let mut pos = 1usize; // LOCAL_SIG (0x07), then the count
            let count = types::compressed_at(&blob, &mut pos)?;
            if slot >= count {
                return None;
            }
            // Stepped over, not decoded: the slots before this one are not asked about.
            for _ in 0..slot {
                types::skip_type(&blob, &mut pos)?;
            }
            unref(read(&blob, &mut pos)?)
        };
        if let Some(local) = locals.iter().find(|l| !l.hidden && l.name == name) {
            return local_type(u32::from(local.slot));
        }
        for closure in locals.iter().filter(|l| l.name.starts_with("CS$<>8__locals")) {
            if let Some(ty) = local_type(u32::from(closure.slot)).and_then(|t| binder::declared_member_type(&t, name, modules)) {
                return Some(ty);
            }
        }
    }
    let names = module.metadata.param_names(frame.method_token).ok()?;
    let seq = names.iter().find(|(seq, n)| *seq > 0 && n == name)?.0;
    let sig = module.metadata.method_props(frame.method_token).ok()?.signature;
    let mut pos = 1usize;
    if sig.first()? & 0x10 != 0 {
        types::compressed_at(&sig, &mut pos)?; // the generic parameter count
    }
    let count = types::compressed_at(&sig, &mut pos)?;
    if seq > count {
        return None;
    }
    // The return type and the parameters before this one, stepped over as the slots are.
    for _ in 0..seq {
        types::skip_type(&sig, &mut pos)?;
    }
    unref(read(&sig, &mut pos)?)
}

/// The static type of a pattern's operand, by declaration and never by evaluation.
fn declared_static(operand: &Expr, cx: &Ctx) -> Option<Static> {
    if let Some(ty) = binder::declared_type(operand, cx.source, cx.frame, cx.modules) {
        return Some(Static::of_type(&ty, cx.modules));
    }
    if let Some(s) = lambda_static(operand, cx) {
        return Some(s);
    }
    let leaf = |e: &Expr| binder::declared_type(e, cx.source, cx.frame, cx.modules).and_then(|t| match Static::of_type(&t, cx.modules).kind {
        Kind::Prim(p) => Some(p),
        _ => None,
    });
    // An operator over primitives: typed by C#'s promotion rules (`this_i + 1` is an `int`).
    if is_operator(operand) {
        if let Some((t, _)) = binder::expression_type(operand, &[], &leaf) {
            return Some(Static::of_prim(t, cx.modules));
        }
    }
    None
}

/// The static type of an operand rooted at a lambda's parameter, where the value it was
/// passed says what it is (2026-10-26). A parameter the delegate passed **unboxed** -- a
/// struct copy, or a C# primitive the interpreter holds as one -- is of exactly that type
/// (a delegate's `object` parameter would have been handed a box, which arrives as a live
/// value), so `p is > 2` over a `decimal[]` converts the `2` to `decimal` as the compiler
/// does, where it was an `int` constant that could never match a decimal: a wrong `false`.
/// A member chain from a copy or a live value is typed by its members' declarations
/// (`s.Price is > 10`). A live parameter on its own, a `T?` and anything else stay unknown.
fn lambda_static(operand: &Expr, cx: &Ctx) -> Option<Static> {
    let e = unparen(operand);
    let root = super::chain_root(e)?;
    let arg = super::LambdaScope::visible(cx.source).into_iter().find(|a| a.name == root)?;
    if let ExprKind::Ident { type_args, .. } = &e.kind {
        if !type_args.is_empty() {
            return None;
        }
        // A `T?` parameter's copy (2026-10-31) is not a static type here: a `T?` stays unknown.
        if let Some(copy) = arg.copy.as_ref().filter(|c| !c.nullable) {
            return Some(Static::of_type(&copy.ty, cx.modules));
        }
        return match (&arg.live, &arg.value) {
            (None, Some(v)) if *v != CsValue::Null && !arg.type_name.ends_with('?') && v.ty() != CsType::String => Some(Static::of_prim(v.ty(), cx.modules)),
            _ => None,
        };
    }
    let root_ty = match (&arg.copy, &arg.live) {
        (Some(copy), _) if !copy.nullable => copy.ty.clone(),
        (_, Some(live)) if !values::is_null_reference(live) => values::peel(live).ok()?.ty,
        _ => return None,
    };
    binder::declared_type_from(&root_ty, root, e, cx.source, cx.frame, cx.modules).map(|t| Static::of_type(&t, cx.modules))
}

fn is_operator(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Paren(inner) => is_operator(inner),
        ExprKind::Literal(_) | ExprKind::Unary { .. } | ExprKind::Binary { .. } | ExprKind::Conditional { .. } | ExprKind::Cast { .. } => true,
        _ => false,
    }
}

// =========================================================================================
// Context
// =========================================================================================

struct Ctx<'a> {
    source: &'a str,
    frame: &'a FrameInfo,
    modules: &'a Modules,
}

fn unparen(e: &Expr) -> &Expr {
    match &e.kind {
        ExprKind::Paren(inner) => unparen(inner),
        _ => e,
    }
}

/// `A.B.C` as its names.
fn dotted(e: &Expr) -> Option<Vec<String>> {
    match &e.kind {
        ExprKind::Ident { name, type_args } if type_args.is_empty() => Some(vec![name.clone()]),
        ExprKind::Member { receiver, name, type_args, null_conditional: false } if type_args.is_empty() => {
            let mut names = dotted(receiver)?;
            names.push(name.clone());
            Some(names)
        }
        _ => None,
    }
}

/// A name chain read as the type it may name (`not System.String`).
fn type_ref_of(e: &Expr) -> Option<TypeRef> {
    let names = dotted(e)?;
    Some(TypeRef {
        kind: TypeRefKind::Named(names.into_iter().map(|name| TypeNamePart { name, type_args: Vec::new() }).collect()),
        span: e.span,
        nullable: false,
        array_ranks: Vec::new(),
        pointer_depth: 0,
    })
}

/// A type written as a name (`x is Color.Red`), read as the constant it may name.
fn expr_of_type_ref(ty: &TypeRef) -> Option<Expr> {
    if ty.nullable || !ty.array_ranks.is_empty() || ty.pointer_depth != 0 {
        return None;
    }
    let TypeRefKind::Named(parts) = &ty.kind else { return None };
    let mut out: Option<Expr> = None;
    for part in parts {
        if !part.type_args.is_empty() {
            return None;
        }
        out = Some(match out {
            None => Expr::new(ExprKind::Ident { name: part.name.clone(), type_args: Vec::new() }, ty.span),
            Some(receiver) => Expr::new(
                ExprKind::Member { receiver: Box::new(receiver), name: part.name.clone(), type_args: Vec::new(), null_conditional: false },
                ty.span,
            ),
        });
    }
    out
}

// =========================================================================================
// Constants
// =========================================================================================

#[derive(Debug, Clone)]
enum Const {
    Null,
    Prim(CsValue),
    /// An enum member or a cast to an enum: its type's C# name and its underlying value.
    Enum { name: String, value: CsValue },
}

/// What a name turned out to be, read as a constant.
enum Named {
    Const(Const),
    NotConstant,
    /// Not a name of anything: the evaluator's own sentence for it.
    Missing(Error),
}

/// The marker a [`ConstLeaves`] leaf answers for a value that is not a constant.
const NOT_CONSTANT: &str = "\u{0}not a constant";

/// `expr` as a C# constant expression (§12.23), or `None` when it is not one: a literal, an
/// enum member, a `const` field, `nameof`, a cast to an enum, and operators over those.
fn constant_of(expr: &Expr, cx: &Ctx) -> Result<Option<Const>> {
    match &expr.kind {
        ExprKind::Paren(inner) => return constant_of(inner, cx),
        ExprKind::Literal(Literal::Null) => return Ok(Some(Const::Null)),
        ExprKind::Default(None) => return Err(msg(CS8505.to_string())),
        ExprKind::NameOf(inner) => {
            return super::names::name_of(inner, cx.source, cx.frame, cx.modules).map(|n| Some(Const::Prim(CsValue::String(n))));
        }
        ExprKind::Cast { ty, operand } if fold::primitive_type(ty).is_none() => {
            let Ok(target) = instantiate::type_from_ast(ty, cx.frame, cx.modules) else { return Ok(None) };
            let st = Static::of_type(&target, cx.modules);
            let Kind::Enum(u) = st.kind else { return Ok(None) };
            return Ok(match constant_of(operand, cx)? {
                Some(Const::Prim(v)) | Some(Const::Enum { value: v, .. }) => {
                    primitive::cast(u, &v).ok().map(|value| Const::Enum { name: st.name.clone(), value })
                }
                _ => None,
            });
        }
        ExprKind::Ident { .. } | ExprKind::Member { .. } => {
            return match named_constant(expr, cx)? {
                Named::Const(c) => Ok(Some(c)),
                Named::NotConstant => Ok(None),
                Named::Missing(e) => Err(e),
            };
        }
        _ => {}
    }
    let mut leaves = ConstLeaves { cx };
    match fold::fold(expr, &mut leaves) {
        Ok(op) if op.constant => Ok(Some(match op.value {
            CsValue::Null => Const::Null,
            v => Const::Prim(v),
        })),
        Ok(_) | Err(FoldError::NotPrimitive) => Ok(None),
        Err(FoldError::Prim(e)) => Err(msg(e.message())),
        Err(FoldError::Leaf(m)) if m == NOT_CONSTANT => Ok(None),
        Err(FoldError::Leaf(m)) => Err(msg(m)),
        // Unreachable from `ConstLeaves`, which reads no value; carried as a throw all the same.
        Err(FoldError::Thrown(t)) => Err(Error::Thrown(t)),
    }
}

/// The fold's leaves for a constant expression: a name that is a constant, and nothing else.
struct ConstLeaves<'a, 'b> {
    cx: &'a Ctx<'b>,
}

impl Leaves for ConstLeaves<'_, '_> {
    fn leaf(&mut self, expr: &Expr) -> FoldResult {
        if !matches!(expr.kind, ExprKind::Ident { .. } | ExprKind::Member { .. }) {
            return Err(FoldError::Leaf(NOT_CONSTANT.into()));
        }
        match named_constant(expr, self.cx) {
            Ok(Named::Const(Const::Prim(v))) => Ok(Operand::constant(v)),
            Ok(Named::Const(_)) => Err(FoldError::NotPrimitive),
            Ok(Named::NotConstant) => Err(FoldError::Leaf(NOT_CONSTANT.into())),
            Ok(Named::Missing(e)) | Err(e) => Err(FoldError::Leaf(e.to_string())),
        }
    }
}

/// A name read as a constant: an enum member, a `const` of a type (`int.MaxValue`) or of the
/// frame's class; anything else that names a value is not a constant.
fn named_constant(expr: &Expr, cx: &Ctx) -> Result<Named> {
    // `int.MaxValue`, `double.NaN`: a member of a predefined type.
    if let ExprKind::Member { receiver, name, type_args, null_conditional: false } = &expr.kind {
        if let (ExprKind::PredefinedType(kw), true) = (&unparen(receiver).kind, type_args.is_empty()) {
            if let Some((idx, _, td)) = kw.predefined_type().and_then(|full| cx.modules.find_type(full)) {
                if let Some(found) = literal_in(idx, td, name, cx)? {
                    return Ok(found);
                }
            }
            return Ok(Named::NotConstant);
        }
    }
    let Some(names) = dotted(expr) else { return Ok(Named::NotConstant) };
    if names.len() >= 2 {
        if let TypePrefix::Found { module, td, next } = super::type_prefix(&names, cx.frame, cx.modules)? {
            if next == names.len() - 1 {
                if let Some(found) = literal_in(module, td, &names[next], cx)? {
                    return Ok(found);
                }
            }
        }
    } else if let Some(module_idx) = cx.frame.module {
        // A `const` of the frame's class or one enclosing it.
        if let Some(module) = cx.modules.get(module_idx) {
            let mut td = match &cx.frame.scope {
                Some(scope) => Some(scope.td),
                None => module.metadata.method_props(cx.frame.method_token).ok().map(|m| m.class),
            };
            while let Some(t) = td {
                if let Some(found) = literal_in(module_idx, t, &names[0], cx)? {
                    return Ok(found);
                }
                td = module.metadata.enclosing_type(t);
            }
        }
    }
    // Something else: a local, a field, a property -- not a constant -- or nothing at all.
    match super::evaluate_tree(expr, cx.source, cx.frame, cx.modules) {
        Ok(_) | Err(Error::Synthetic { .. } | Error::Copy(_)) => Ok(Named::NotConstant),
        Err(e) => Ok(Named::Missing(e)),
    }
}

/// A field of one TypeDef read as a constant: `None` when the type declares no field of
/// that name, `NotConstant` for one that is not a literal.
fn literal_in(module_idx: usize, td: u32, name: &str, cx: &Ctx) -> Result<Option<Named>> {
    let Some(module) = cx.modules.get(module_idx) else { return Ok(None) };
    for fd in module.metadata.enum_fields(td)? {
        let f = module.metadata.field_props(fd)?;
        if f.name != name {
            continue;
        }
        let Some((et, bytes)) = &f.constant else { return Ok(Some(Named::NotConstant)) };
        if f.attrs & fdLiteral as u32 == 0 {
            return Ok(Some(Named::NotConstant));
        }
        let Some(value) = binder::constant_blob(*et, bytes) else { return Ok(Some(Named::NotConstant)) };
        if values::is_enum(module, td).unwrap_or(false) {
            let class = com_get!(module.raw, GetClassFromToken => ICorDebugClass, td)?;
            let ty = instantiate::instantiate(&class, &[], cx.modules)?;
            return Ok(Some(Named::Const(Const::Enum { name: types::type_name(&ty, cx.modules)?, value })));
        }
        // An enum-typed `const` of some other class is stored as its underlying integer.
        if f.signature.get(1).map(|&b| u32::from(b)) != Some(*et) {
            return Ok(Some(Named::NotConstant));
        }
        return Ok(Some(Named::Const(Const::Prim(value))));
    }
    Ok(None)
}

/// A constant compared with a value: converted to the value's type when that is known, or
/// tested against the value's runtime type when it is `object`, an interface or unknown.
#[derive(Debug, Clone)]
struct MatchValue {
    value: CsValue,
    /// The runtime type a value must have before it is compared (a constant on `object`).
    runtime: Option<String>,
}

/// §11.2.2: a constant pattern's constant converts implicitly to the input type. `None`
/// for `null`, which matches a null.
fn convert_constant(c: &Const, written: &Expr, s: &Static) -> Result<Option<MatchValue>> {
    let target = s.value();
    let exact = |value: CsValue| Ok(Some(MatchValue { value, runtime: None }));
    let open = matches!(target.kind, Kind::Object | Kind::ValueBase | Kind::Interface | Kind::Unknown);
    match (c, target.kind) {
        (Const::Null, _) => {
            if s.nullable() {
                Ok(None)
            } else {
                Err(cs0037(s))
            }
        }
        (Const::Prim(v), _) if open => Ok(Some(MatchValue { value: v.clone(), runtime: Some(v.ty().name().to_string()) })),
        (Const::Enum { name, value }, _) if open => Ok(Some(MatchValue { value: value.clone(), runtime: Some(name.clone()) })),
        // The compiler names the input's whole type, `int?` and all.
        (Const::Prim(v), Kind::Prim(t)) => exact(convert_prim(v, written, t, &s.name)?),
        (Const::Enum { name, value }, Kind::Enum(_)) => {
            if *name == target.name {
                exact(value.clone())
            } else {
                Err(cs0266(name, &s.name))
            }
        }
        (Const::Prim(v), Kind::Enum(u)) => {
            // The literal 0 converts to every enum (§10.2.4); nothing else does.
            if v.ty().is_integral() && v.ty() != CsType::Char && is_zero(v) {
                exact(primitive::cast(u, v)?)
            } else if v.ty().is_numeric() {
                Err(cs0266(v.ty().name(), &s.name))
            } else {
                Err(cs0029(v.ty().name(), &s.name))
            }
        }
        (Const::Enum { name, .. }, Kind::Prim(t)) if t.is_numeric() => Err(cs0266(name, &s.name)),
        (Const::Prim(v), _) => Err(cs0029(v.ty().name(), &s.name)),
        (Const::Enum { name, .. }, _) => Err(cs0029(name, &s.name)),
    }
}

fn is_zero(v: &CsValue) -> bool {
    matches!(
        v,
        CsValue::SByte(0) | CsValue::Byte(0) | CsValue::Short(0) | CsValue::UShort(0) | CsValue::Int(0) | CsValue::UInt(0) | CsValue::Long(0) | CsValue::ULong(0)
    )
}

/// A primitive constant to a primitive type, with the compiler's sentence where it does not
/// convert implicitly.
fn convert_prim(v: &CsValue, written: &Expr, t: CsType, to: &str) -> Result<CsValue> {
    let f = v.ty();
    if f == t {
        return Ok(v.clone());
    }
    let non_numeric = |x: CsType| matches!(x, CsType::String | CsType::Bool | CsType::Null);
    if non_numeric(f) || non_numeric(t) {
        return Err(cs0029(f.name(), to));
    }
    if primitive::implicit_numeric_conversion(f, t) {
        return Ok(primitive::convert(v, t)?);
    }
    if primitive::constant_converts(v, t) {
        return Ok(primitive::cast(t, v)?);
    }
    let double_literal = matches!(unparen(written).kind, ExprKind::Literal(Literal::Real { kind: RealKind::Double, .. }));
    if double_literal && matches!(t, CsType::Float | CsType::Decimal) {
        let suffix = if t == CsType::Float { 'F' } else { 'M' };
        return Err(msg(format!(
            "Literal of type double cannot be implicitly converted to type '{to}'; use an '{suffix}' suffix to create a literal of this type"
        )));
    }
    if (f == CsType::Int || (f == CsType::Long && t == CsType::ULong)) && t.is_integral() && t != CsType::Char {
        let shown = match v {
            CsValue::Int(n) => n.to_string(),
            CsValue::Long(n) => n.to_string(),
            other => format!("{other:?}"),
        };
        return Err(msg(format!("Constant value '{shown}' cannot be converted to a '{to}'")));
    }
    Err(cs0266(f.name(), to))
}

fn is_nan(v: &CsValue) -> bool {
    matches!(v, CsValue::Double(d) if d.is_nan()) || matches!(v, CsValue::Float(f) if f.is_nan())
}

// =========================================================================================
// Binding
// =========================================================================================

/// A pattern bound against its input's static type: constants converted, types resolved.
#[derive(Clone)]
enum Bound {
    Null,
    Equal(MatchValue),
    Relational(BinaryOp, MatchValue),
    /// A non-null value whose runtime type converts to `target`; `statically` when every
    /// non-null value of the input type does.
    Type { target: ComPtr<ICorDebugType>, statically: bool },
    NotNull,
    All,
    Declare { name: String, ty: Static, inner: Box<Bound> },
    Not(Box<Bound>),
    And(Box<Bound>, Box<Bound>),
    Or(Box<Bound>, Box<Bound>),
    /// A member of the (non-null) value, read and matched.
    Member { name: String, inner: Box<Bound> },
}

fn bind(p: &Pattern, s: &Static, cx: &Ctx) -> Result<Bound> {
    let quoted = p.span.slice(cx.source).unwrap_or_default();
    match &p.kind {
        PatternKind::Discard => Ok(Bound::All),
        PatternKind::Paren(inner) => bind(inner, s, cx),
        PatternKind::Not(inner) => Ok(Bound::Not(Box::new(bind(inner, s, cx)?))),
        PatternKind::And(a, b) => Ok(Bound::And(Box::new(bind(a, s, cx)?), Box::new(bind(b, s, cx)?))),
        PatternKind::Or(a, b) => Ok(Bound::Or(Box::new(bind(a, s, cx)?), Box::new(bind(b, s, cx)?))),
        PatternKind::Constant(e) => {
            // A name is a type first (`not System.String`), as the compiler binds it.
            if let Some(tr) = type_ref_of(e) {
                if let Ok(ty) = instantiate::type_from_ast(&tr, cx.frame, cx.modules) {
                    return type_bound(&ty, &tr, s, cx);
                }
            }
            constant_bound(e, s, cx)
        }
        PatternKind::Type(tr) => match instantiate::type_from_ast(tr, cx.frame, cx.modules) {
            Ok(ty) => type_bound(&ty, tr, s, cx),
            Err(type_error) => match expr_of_type_ref(tr) {
                // A name that is no type may be a constant (`A or B`).
                Some(e) => constant_bound(&e, s, cx).map_err(|e| if matches!(e, Error::Message(ref m) if m.starts_with("The name")) { type_error } else { e }),
                None => Err(type_error),
            },
        },
        PatternKind::Declaration { ty, designation } => {
            let target = instantiate::type_from_ast(ty, cx.frame, cx.modules)?;
            let test = type_bound(&target, ty, s, cx)?;
            declare(designation, Static::of_type(&target, cx.modules), test, quoted)
        }
        PatternKind::Var(designation) => declare(designation, s.clone(), Bound::All, quoted),
        PatternKind::Relational { op, value } => {
            let c = constant_of(value, cx)?.ok_or_else(|| cs9135(s))?;
            if let Const::Prim(v) = &c {
                if is_nan(v) {
                    return Err(msg(CS8782.to_string()));
                }
            }
            let Some(mv) = convert_constant(&c, value, s)? else {
                return Err(if s.nullable() { cs8781(&s.short()) } else { cs0037(s) });
            };
            let target = s.value();
            let ordered_value = |t: CsType| t.is_numeric() || t == CsType::Char;
            let (ordered, name) = match target.kind {
                Kind::Prim(t) => (ordered_value(t), target.short()),
                Kind::Enum(_) => (true, target.short()),
                Kind::Object | Kind::ValueBase | Kind::Interface | Kind::Unknown => {
                    let enum_constant = matches!(c, Const::Enum { .. });
                    (enum_constant || ordered_value(mv.value.ty()), mv.runtime.clone().unwrap_or_default())
                }
                _ => (false, target.short()),
            };
            if !ordered {
                return Err(cs8781(&name));
            }
            Ok(Bound::Relational(*op, mv))
        }
        PatternKind::Recursive { ty, positional, properties, designation } => {
            if positional.is_some() {
                return Err(not_built(quoted, "a positional pattern deconstructs its input (a Deconstruct method, or ITuple), and that is not built here"));
            }
            let (test, narrowed) = match ty {
                Some(tr) => {
                    let target = instantiate::type_from_ast(tr, cx.frame, cx.modules)?;
                    (type_bound(&target, tr, s, cx)?, Static::of_type(&target, cx.modules))
                }
                None => (if s.nullable() { Bound::NotNull } else { Bound::All }, s.value().clone()),
            };
            let mut bound = test;
            for sub in properties.iter().flatten() {
                let Some(path) = sub.name.as_ref().and_then(dotted) else {
                    return Err(not_built(quoted, "a property pattern's subpattern names the member it reads"));
                };
                bound = Bound::And(Box::new(bound), Box::new(member_bound(&narrowed, &path, &sub.pattern, cx)?));
            }
            match designation {
                Some(d) => declare(d, narrowed, bound, quoted),
                None => Ok(bound),
            }
        }
        PatternKind::List { .. } | PatternKind::Slice(_) => Err(not_built(
            quoted,
            "a list pattern reads its input through Length or Count and an indexer, and that is not built here",
        )),
    }
}

fn declare(designation: &Designation, ty: Static, inner: Bound, quoted: &str) -> Result<Bound> {
    match designation {
        Designation::Single { name, .. } => Ok(Bound::Declare { name: name.clone(), ty, inner: Box::new(inner) }),
        Designation::Discard(_) => Ok(inner),
        Designation::Parenthesized(_) => Err(not_built(quoted, "a parenthesised designation deconstructs the value, and that is not built here")),
    }
}

fn constant_bound(e: &Expr, s: &Static, cx: &Ctx) -> Result<Bound> {
    let c = constant_of(e, cx)?.ok_or_else(|| cs9135(s))?;
    Ok(match convert_constant(&c, e, s)? {
        None => Bound::Null,
        Some(mv) => Bound::Equal(mv),
    })
}

/// A type pattern: `T?` is CS8116, a type no value of the input could be CS8121.
fn type_bound(target: &ComPtr<ICorDebugType>, written: &TypeRef, s: &Static, cx: &Ctx) -> Result<Bound> {
    let t = Static::of_type(target, cx.modules);
    if written.nullable || t.kind == Kind::Nullable {
        let inner = t.inner.as_ref().map(|i| i.name.clone()).unwrap_or_default();
        return Err(cs8116(&t.short(), &short_name(&inner)));
    }
    if !may_match(s, &t, cx) {
        return Err(cs8121(s, &t));
    }
    let statically = converts(s.value(), &t, cx) == Some(true);
    Ok(Bound::Type { target: target.clone(), statically })
}

fn member_bound(owner: &Static, path: &[String], pattern: &Pattern, cx: &Ctx) -> Result<Bound> {
    let first = &path[0];
    let Some(owner_ty) = &owner.ty else {
        return Err(not_built(first, "the type of the value it is a member of is not known here"));
    };
    let member_ty = binder::declared_member_type(owner_ty, first, cx.modules).ok_or_else(|| cs0117(&owner.short(), first))?;
    let ms = Static::of_type(&member_ty, cx.modules);
    let inner = if path.len() == 1 {
        bind(pattern, &ms, cx)?
    } else {
        let rest = member_bound(&ms, &path[1..], pattern, cx)?;
        if ms.nullable() {
            Bound::And(Box::new(Bound::NotNull), Box::new(rest))
        } else {
            rest
        }
    };
    Ok(Bound::Member { name: first.clone(), inner: Box::new(inner) })
}

// =========================================================================================
// Matching
// =========================================================================================

/// The value a pattern tests, as the engine holds it.
#[derive(Clone)]
struct Subject {
    live: Option<ComPtr<ICorDebugValue>>,
    /// As a C# primitive (an enum by its underlying value).
    value: Option<CsValue>,
    copy: Option<values::StructCopy>,
    null: bool,
    runtime: Option<ComPtr<ICorDebugType>>,
    runtime_name: String,
}

impl Subject {
    fn null() -> Subject {
        Subject { live: None, value: None, copy: None, null: true, runtime: None, runtime_name: "<null>".into() }
    }

    fn computed(v: CsValue, cx: &Ctx) -> Subject {
        if v == CsValue::Null {
            return Subject::null();
        }
        Subject {
            runtime: binder::named_type_public(v.ty().name(), cx.modules),
            runtime_name: v.ty().name().to_string(),
            value: Some(v),
            live: None,
            copy: None,
            null: false,
        }
    }

    fn of_input(input: binder::PatternInput, cx: &Ctx) -> Result<Subject> {
        if input.null {
            return Ok(Subject::null());
        }
        if let Some(v) = input.live {
            return Subject::of_live(v, cx);
        }
        if let Some(copy) = input.copy {
            let name = types::type_name(&copy.ty, cx.modules).unwrap_or_default();
            return Ok(Subject { runtime: Some(copy.ty.clone()), runtime_name: name, copy: Some(copy), live: None, value: None, null: false });
        }
        match input.value {
            Some(v) => Ok(Subject::computed(v, cx)),
            None => Ok(Subject::null()),
        }
    }

    fn of_live(v: ComPtr<ICorDebugValue>, cx: &Ctx) -> Result<Subject> {
        if values::is_null_reference(&v) {
            return Ok(Subject::null());
        }
        let peeled = values::peel(&v)?;
        let name = types::type_name(&peeled.ty, cx.modules)?;
        let st = Static::of_type(&peeled.ty, cx.modules);
        let frame = Some(&cx.frame.frame);
        match st.kind {
            Kind::Nullable => {
                let has = values::member(&v, "hasValue", cx.modules, frame)?;
                if super::primitive_of(&has, cx.modules, cx.frame) != Some(CsValue::Bool(true)) {
                    return Ok(Subject::null());
                }
                Subject::of_live(values::member(&v, "value", cx.modules, frame)?, cx)
            }
            Kind::Enum(_) => {
                let raw = values::member(&peeled.value, "value__", cx.modules, frame)?;
                let value = super::primitive_of(&raw, cx.modules, cx.frame);
                Ok(Subject { live: Some(v), value, copy: None, null: false, runtime: Some(peeled.ty), runtime_name: name })
            }
            _ => {
                let value = super::primitive_of(&v, cx.modules, cx.frame).filter(|p| *p != CsValue::Null);
                Ok(Subject { live: Some(v), value, copy: None, null: false, runtime: Some(peeled.ty), runtime_name: name })
            }
        }
    }

    /// A member of this (non-null) value: a field, else a getter, interpreted.
    fn member(&self, name: &str, cx: &Ctx) -> Result<Subject> {
        let read = |r: Result<ComPtr<ICorDebugValue>>| -> Result<Subject> {
            match r {
                Ok(v) => Subject::of_live(v, cx),
                Err(Error::Synthetic { value, type_name }) => {
                    if value == "null" {
                        return Ok(Subject::null());
                    }
                    if type_name == "string" {
                        if let Some(text) = super::string_literal(&value) {
                            return Ok(Subject::computed(CsValue::String(text), cx));
                        }
                    }
                    match super::parse_primitive(&value, &type_name) {
                        Some(cs) => Ok(Subject::computed(cs, cx)),
                        None => Err(not_built(name, &format!("its value is a computed '{type_name}', which a pattern does not read"))),
                    }
                }
                Err(Error::Copy(copy)) => {
                    let n = types::type_name(&copy.ty, cx.modules).unwrap_or_default();
                    Ok(Subject { runtime: Some(copy.ty.clone()), runtime_name: n, copy: Some(copy), live: None, value: None, null: false })
                }
                Err(e) => Err(e),
            }
        };
        if let Some(live) = &self.live {
            let walked = super::walk_steps(live.clone(), vec![Step::Member(name.to_string())], None, name, cx.frame, cx.modules).map(|(v, _)| v);
            return read(walked);
        }
        if let Some(copy) = &self.copy {
            return read(super::getter::copy_member(copy, name, cx.modules, Some(&cx.frame.frame)));
        }
        if let (Some(CsValue::String(text)), "Length") = (&self.value, name) {
            return Ok(Subject::computed(CsValue::Int(text.encode_utf16().count() as i32), cx));
        }
        Err(not_built(name, "the value it is a member of is not one the program holds"))
    }

    /// The variable a declaration binds. An enum's is not handed to the fold as its underlying
    /// integer, which C# would not let it be used as.
    fn binding(&self, name: &str, ty: &Static) -> LambdaArg {
        let value = if matches!(ty.value().kind, Kind::Enum(_)) { None } else { self.value.clone() };
        LambdaArg { name: name.to_string(), value, live: self.live.clone(), type_name: ty.name.clone(), copy: None }
    }
}

fn same_value(a: &CsValue, b: &CsValue) -> Result<bool> {
    if is_nan(a) && is_nan(b) {
        return Ok(true);
    }
    compare(BinaryOp::Equal, a, b)
}

fn compare(op: BinaryOp, a: &CsValue, b: &CsValue) -> Result<bool> {
    Ok(primitive::binary(op, &Operand::live(a.clone()), &Operand::live(b.clone()))? == CsValue::Bool(true))
}

/// Whether the subject matches; every variable a matching declaration names is bound into
/// `binds`, whatever the patterns around it make of the match -- `not string s` assigns `s`
/// when it fails, and definite assignment ([`check`]) is what keeps a use honest.
fn matches(b: &Bound, subject: &Subject, cx: &Ctx, binds: &mut Vec<(LambdaArg, Static)>) -> Result<bool> {
    let typed_value = |mv: &MatchValue| -> Option<CsValue> {
        if subject.null {
            return None;
        }
        if let Some(rt) = &mv.runtime {
            if subject.runtime_name != *rt {
                return None;
            }
        }
        subject.value.clone()
    };
    Ok(match b {
        Bound::Null => subject.null,
        Bound::All => true,
        Bound::NotNull => !subject.null,
        Bound::Equal(mv) => match typed_value(mv) {
            Some(v) => same_value(&v, &mv.value)?,
            None => false,
        },
        Bound::Relational(op, mv) => match typed_value(mv) {
            Some(v) => compare(*op, &v, &mv.value)?,
            None => false,
        },
        Bound::Type { target, .. } => {
            if subject.null {
                return Ok(false);
            }
            let Some(runtime) = &subject.runtime else {
                return Err(not_built(&subject.runtime_name, "its runtime type is not known here"));
            };
            let mut memory = DebuggeeMemory::new(cx.modules, Some(&cx.frame.frame));
            memory.is_instance_of(runtime, target).map_err(|e| Error::Unsupported(format!("the type test is not evaluated: {e}")))?
        }
        Bound::Declare { name, ty, inner } => {
            let matched = matches(inner, subject, cx, binds)?;
            if matched {
                binds.retain(|(a, _)| a.name != *name);
                binds.push((subject.binding(name, ty), ty.clone()));
            }
            matched
        }
        Bound::Not(inner) => !matches(inner, subject, cx, binds)?,
        Bound::And(a, b) => matches(a, subject, cx, binds)? && matches(b, subject, cx, binds)?,
        Bound::Or(a, b) => matches(a, subject, cx, binds)? || matches(b, subject, cx, binds)?,
        Bound::Member { name, inner } => {
            if subject.null {
                return Ok(false);
            }
            let member = subject.member(name, cx)?;
            matches(inner, &member, cx, binds)?
        }
    })
}

// =========================================================================================
// Never matches: a value-set analysis (CS8518, CS8510)
// =========================================================================================

/// Where `f64`s sort, as integers, so `> 2.02` is `>= next_up(2.02)` and the integral
/// machinery covers floating point; NaN is a key of its own outside every range.
const NAN_KEY: i128 = 1 << 100;

fn key64(x: f64) -> i128 {
    let b = x.to_bits() as i64;
    i128::from(if b >= 0 { b } else { -(b & i64::MAX) - 1 })
}

fn key32(x: f32) -> i128 {
    let b = x.to_bits() as i32;
    i128::from(if b >= 0 { b } else { -(b & i32::MAX) - 1 })
}

#[derive(Debug, Clone, PartialEq)]
enum Rest {
    Empty,
    /// Some values, which ones not modelled.
    Unknown,
    /// Every non-null value, in a universe that is not modelled (a class, a struct).
    Any,
    Keys(Vec<(i128, i128)>),
    /// A finite set of strings, or (`except`) every string but those.
    Strings { except: bool, set: BTreeSet<String> },
}

#[derive(Debug, Clone, PartialEq)]
struct Dom {
    null: bool,
    rest: Rest,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Keying {
    Integral,
    F32,
    F64,
    Strings,
    None,
}

struct Universe {
    full: Dom,
    keying: Keying,
}

fn universe(s: &Static) -> Universe {
    let v = s.value();
    let null = s.nullable();
    let ints = |lo: i128, hi: i128| Universe { full: Dom { null, rest: Rest::Keys(vec![(lo, hi)]) }, keying: Keying::Integral };
    let prim = match v.kind {
        Kind::Prim(t) | Kind::Enum(t) => Some(t),
        _ => None,
    };
    match prim {
        Some(CsType::Bool) => ints(0, 1),
        Some(CsType::Char) => ints(0, 0xFFFF),
        Some(CsType::SByte) => ints(i8::MIN.into(), i8::MAX.into()),
        Some(CsType::Byte) => ints(0, u8::MAX.into()),
        Some(CsType::Short) => ints(i16::MIN.into(), i16::MAX.into()),
        Some(CsType::UShort) => ints(0, u16::MAX.into()),
        Some(CsType::Int) => ints(i32::MIN.into(), i32::MAX.into()),
        Some(CsType::UInt) => ints(0, u32::MAX.into()),
        Some(CsType::Long) => ints(i64::MIN.into(), i64::MAX.into()),
        Some(CsType::ULong) => ints(0, u64::MAX.into()),
        Some(CsType::Float) => Universe {
            full: Dom { null, rest: Rest::Keys(vec![(key32(f32::NEG_INFINITY), key32(f32::INFINITY)), (NAN_KEY, NAN_KEY)]) },
            keying: Keying::F32,
        },
        Some(CsType::Double) => Universe {
            full: Dom { null, rest: Rest::Keys(vec![(key64(f64::NEG_INFINITY), key64(f64::INFINITY)), (NAN_KEY, NAN_KEY)]) },
            keying: Keying::F64,
        },
        // A decimal is placed by its nearest double: an approximation, recorded, that can only
        // fail to see two decimals closer than a double tells apart.
        Some(CsType::Decimal) => Universe { full: Dom { null, rest: Rest::Keys(vec![(key64(f64::MIN), key64(f64::MAX))]) }, keying: Keying::F64 },
        Some(CsType::String) => Universe { full: Dom { null, rest: Rest::Strings { except: true, set: BTreeSet::new() } }, keying: Keying::Strings },
        _ => Universe { full: Dom { null, rest: Rest::Any }, keying: Keying::None },
    }
}

/// The keys a value occupies: one, or for a floating-point zero both of them (`0.0 == -0.0`).
fn keys_of(v: &CsValue, keying: Keying) -> Option<(i128, i128)> {
    let as_f64 = |v: &CsValue| -> Option<f64> {
        Some(match v {
            CsValue::Double(d) => *d,
            CsValue::Float(f) => f64::from(*f),
            CsValue::Decimal(d) => d.to_string().parse().ok()?,
            CsValue::Int(n) => f64::from(*n),
            CsValue::Long(n) => *n as f64,
            _ => return None,
        })
    };
    match keying {
        Keying::Integral => {
            let k = match v {
                CsValue::Bool(b) => i128::from(*b),
                CsValue::Char(c) => i128::from(*c),
                CsValue::SByte(n) => i128::from(*n),
                CsValue::Byte(n) => i128::from(*n),
                CsValue::Short(n) => i128::from(*n),
                CsValue::UShort(n) => i128::from(*n),
                CsValue::Int(n) => i128::from(*n),
                CsValue::UInt(n) => i128::from(*n),
                CsValue::Long(n) => i128::from(*n),
                CsValue::ULong(n) => i128::from(*n),
                _ => return None,
            };
            Some((k, k))
        }
        Keying::F32 => {
            let x = as_f64(v)? as f32;
            if x.is_nan() {
                return Some((NAN_KEY, NAN_KEY));
            }
            if x == 0.0 {
                return Some((key32(-0.0), key32(0.0)));
            }
            Some((key32(x), key32(x)))
        }
        Keying::F64 => {
            let x = as_f64(v)?;
            if x.is_nan() {
                return Some((NAN_KEY, NAN_KEY));
            }
            if x == 0.0 {
                return Some((key64(-0.0), key64(0.0)));
            }
            Some((key64(x), key64(x)))
        }
        Keying::Strings | Keying::None => None,
    }
}

fn norm(mut v: Vec<(i128, i128)>) -> Vec<(i128, i128)> {
    v.retain(|(lo, hi)| lo <= hi);
    v.sort();
    let mut out: Vec<(i128, i128)> = Vec::new();
    for (lo, hi) in v {
        match out.last_mut() {
            Some(last) if lo <= last.1.saturating_add(1) => last.1 = last.1.max(hi),
            _ => out.push((lo, hi)),
        }
    }
    out
}

fn keys_rest(v: Vec<(i128, i128)>) -> Rest {
    let v = norm(v);
    if v.is_empty() {
        Rest::Empty
    } else {
        Rest::Keys(v)
    }
}

fn intersect_keys(a: &[(i128, i128)], b: &[(i128, i128)]) -> Vec<(i128, i128)> {
    let mut out = Vec::new();
    for &(alo, ahi) in a {
        for &(blo, bhi) in b {
            let (lo, hi) = (alo.max(blo), ahi.min(bhi));
            if lo <= hi {
                out.push((lo, hi));
            }
        }
    }
    out
}

fn minus_keys(a: &[(i128, i128)], b: &[(i128, i128)]) -> Vec<(i128, i128)> {
    let b = norm(b.to_vec());
    let mut gaps = Vec::new();
    let mut from = i128::MIN + 1;
    for &(lo, hi) in &b {
        gaps.push((from, lo - 1));
        from = hi + 1;
    }
    gaps.push((from, i128::MAX - 1));
    intersect_keys(a, &norm(gaps))
}

fn strings(except: bool, set: BTreeSet<String>) -> Rest {
    if !except && set.is_empty() {
        Rest::Empty
    } else {
        Rest::Strings { except, set }
    }
}

fn rest_and(a: &Rest, b: &Rest) -> Rest {
    match (a, b) {
        (Rest::Empty, _) | (_, Rest::Empty) => Rest::Empty,
        (Rest::Any, x) | (x, Rest::Any) => x.clone(),
        (Rest::Unknown, _) | (_, Rest::Unknown) => Rest::Unknown,
        (Rest::Keys(x), Rest::Keys(y)) => keys_rest(intersect_keys(x, y)),
        (Rest::Strings { except: ea, set: sa }, Rest::Strings { except: eb, set: sb }) => match (ea, eb) {
            (false, false) => strings(false, sa.intersection(sb).cloned().collect()),
            (false, true) => strings(false, sa.difference(sb).cloned().collect()),
            (true, false) => strings(false, sb.difference(sa).cloned().collect()),
            (true, true) => strings(true, sa.union(sb).cloned().collect()),
        },
        _ => Rest::Unknown,
    }
}

fn rest_or(a: &Rest, b: &Rest) -> Rest {
    match (a, b) {
        (Rest::Empty, x) | (x, Rest::Empty) => x.clone(),
        (Rest::Any, _) | (_, Rest::Any) => Rest::Any,
        (Rest::Unknown, _) | (_, Rest::Unknown) => Rest::Unknown,
        (Rest::Keys(x), Rest::Keys(y)) => keys_rest(x.iter().chain(y.iter()).copied().collect()),
        (Rest::Strings { except: ea, set: sa }, Rest::Strings { except: eb, set: sb }) => match (ea, eb) {
            (false, false) => strings(false, sa.union(sb).cloned().collect()),
            (false, true) => strings(true, sb.difference(sa).cloned().collect()),
            (true, false) => strings(true, sa.difference(sb).cloned().collect()),
            (true, true) => strings(true, sa.intersection(sb).cloned().collect()),
        },
        _ => Rest::Unknown,
    }
}

fn rest_not(a: &Rest, full: &Rest) -> Rest {
    match a {
        Rest::Empty => full.clone(),
        Rest::Any => Rest::Empty,
        Rest::Unknown => Rest::Unknown,
        Rest::Keys(x) => match full {
            Rest::Keys(f) => keys_rest(minus_keys(f, x)),
            _ => Rest::Unknown,
        },
        Rest::Strings { except, set } => strings(!except, set.clone()),
    }
}

impl Universe {
    fn and(&self, a: &Dom, b: &Dom) -> Dom {
        Dom { null: a.null && b.null, rest: rest_and(&a.rest, &b.rest) }
    }
    fn or(&self, a: &Dom, b: &Dom) -> Dom {
        Dom { null: a.null || b.null, rest: rest_or(&a.rest, &b.rest) }
    }
    fn not(&self, a: &Dom) -> Dom {
        Dom { null: self.full.null && !a.null, rest: rest_not(&a.rest, &self.full.rest) }
    }
    fn empty(&self) -> Dom {
        Dom { null: false, rest: Rest::Empty }
    }
    fn is_empty(d: &Dom) -> bool {
        !d.null && d.rest == Rest::Empty
    }
    /// Whether every value in `a` is proved to be in `b`.
    fn subset(&self, a: &Dom, b: &Dom) -> bool {
        if a.null && !b.null {
            return false;
        }
        Universe::is_empty(&Dom { null: false, rest: rest_and(&a.rest, &rest_not(&b.rest, &self.full.rest)) })
    }

    fn domain(&self, b: &Bound) -> Dom {
        let some = |rest: Rest| Dom { null: false, rest };
        let full_values = some(self.full.rest.clone());
        match b {
            Bound::Null => Dom { null: true, rest: Rest::Empty },
            Bound::All => self.full.clone(),
            Bound::NotNull => full_values,
            Bound::Equal(mv) => {
                if mv.runtime.is_some() {
                    return some(Rest::Unknown);
                }
                match (self.keying, &mv.value) {
                    (Keying::Strings, CsValue::String(s)) => some(strings(false, [s.clone()].into_iter().collect())),
                    (k, v) => match keys_of(v, k) {
                        Some((lo, hi)) => some(rest_and(&keys_rest(vec![(lo, hi)]), &self.full.rest)),
                        None => some(Rest::Unknown),
                    },
                }
            }
            Bound::Relational(op, mv) => {
                if mv.runtime.is_some() {
                    return some(Rest::Unknown);
                }
                let (Some((clo, chi)), Rest::Keys(full)) = (keys_of(&mv.value, self.keying), &self.full.rest) else {
                    return some(Rest::Unknown);
                };
                let (lo, hi) = (full[0].0, full[0].1);
                let range = match op {
                    BinaryOp::Less => (lo, clo - 1),
                    BinaryOp::LessOrEqual => (lo, chi),
                    BinaryOp::Greater => (chi + 1, hi),
                    _ => (clo, hi),
                };
                some(keys_rest(vec![range]))
            }
            Bound::Type { statically: true, .. } => full_values,
            Bound::Type { .. } | Bound::Member { .. } => some(Rest::Unknown),
            Bound::Declare { inner, .. } => self.domain(inner),
            Bound::Not(inner) => self.not(&self.domain(inner)),
            Bound::And(a, b) => self.and(&self.domain(a), &self.domain(b)),
            Bound::Or(a, b) => self.or(&self.domain(a), &self.domain(b)),
        }
    }
}

// =========================================================================================
// The scope of the variables a pattern declares
// =========================================================================================

struct Scope {
    text: String,
    depth: usize,
    /// Every variable the expression's patterns declare, in any of its scopes.
    declared: Vec<String>,
    /// Those bound on the path the evaluation has taken.
    bound: Vec<LambdaArg>,
    /// The declared type of each bound variable, for typing a `switch` arm that reads one.
    types: Vec<(String, Static)>,
}

thread_local! {
    static SCOPES: RefCell<Vec<Scope>> = const { RefCell::new(Vec::new()) };
}

/// Holds an expression's pattern scope open while it is evaluated; the outermost one clears it.
pub(super) struct ScopeGuard {
    text: String,
}

impl Drop for ScopeGuard {
    fn drop(&mut self) {
        SCOPES.with(|scopes| {
            let mut scopes = scopes.borrow_mut();
            if let Some(i) = scopes.iter().rposition(|s| s.text == self.text) {
                scopes[i].depth -= 1;
                if scopes[i].depth == 0 {
                    scopes.remove(i);
                }
            }
        });
    }
}

fn with_scope<T>(text: &str, f: impl FnOnce(Option<&mut Scope>) -> T) -> T {
    SCOPES.with(|scopes| {
        let mut scopes = scopes.borrow_mut();
        let found = scopes.iter_mut().rev().find(|s| s.text == text);
        f(found)
    })
}

fn enter(text: &str, declared: Vec<String>) -> ScopeGuard {
    let reentered = with_scope(text, |s| match s {
        Some(s) => {
            s.depth += 1;
            true
        }
        None => false,
    });
    if !reentered {
        SCOPES.with(|scopes| scopes.borrow_mut().push(Scope { text: text.to_string(), depth: 1, declared, bound: Vec::new(), types: Vec::new() }));
    }
    ScopeGuard { text: text.to_string() }
}

/// The pattern variables bound for an evaluation of `text`, for [`super::LambdaScope::visible`].
pub(super) fn bound(text: &str) -> Vec<LambdaArg> {
    with_scope(text, |s| s.map(|s| s.bound.clone()).unwrap_or_default())
}

fn declared(text: &str) -> Vec<String> {
    with_scope(text, |s| s.map(|s| s.declared.clone()).unwrap_or_default())
}

fn unbind(text: &str, names: &[String]) {
    with_scope(text, |s| {
        if let Some(s) = s {
            s.bound.retain(|a| !names.contains(&a.name));
        }
    });
}

fn bind_all(text: &str, args: Vec<(LambdaArg, Static)>) {
    with_scope(text, |s| {
        if let Some(s) = s {
            for (arg, ty) in args {
                s.bound.retain(|a| a.name != arg.name);
                s.types.retain(|(n, _)| *n != arg.name);
                s.types.push((arg.name.clone(), ty));
                s.bound.push(arg);
            }
        }
    });
}

fn bound_types(text: &str) -> Vec<(String, Static)> {
    with_scope(text, |s| s.map(|s| s.types.clone()).unwrap_or_default())
}

/// Every variable an expression's patterns declare, its `switch` arms' included.
fn declared_in(e: &Expr, out: &mut Vec<String>) {
    match &e.kind {
        ExprKind::IsPattern { pattern, .. } => out.extend(designated(pattern)),
        ExprKind::Switch { arms, .. } => {
            for arm in arms {
                out.extend(designated(&arm.pattern));
            }
        }
        _ => {}
    }
    each_child(e, &mut |c| declared_in(c, out));
}

/// The variables an arm's scope holds: its pattern's, and those its guard and value declare.
fn arm_scope(arm: &SwitchArm) -> Vec<String> {
    let mut out = designated(&arm.pattern);
    if let Some(guard) = &arm.guard {
        declared_in(guard, &mut out);
    }
    declared_in(&arm.value, &mut out);
    out
}

/// The variables a pattern declares, by name.
fn designated(p: &Pattern) -> Vec<String> {
    fn of_designation(d: &Designation, out: &mut Vec<String>) {
        match d {
            Designation::Single { name, .. } => out.push(name.clone()),
            Designation::Discard(_) => {}
            Designation::Parenthesized(parts) => parts.iter().for_each(|p| of_designation(p, out)),
        }
    }
    fn walk(p: &Pattern, out: &mut Vec<String>) {
        match &p.kind {
            PatternKind::Declaration { designation, .. } | PatternKind::Var(designation) => of_designation(designation, out),
            PatternKind::Not(i) | PatternKind::Paren(i) => walk(i, out),
            PatternKind::Slice(i) => {
                if let Some(i) = i {
                    walk(i, out)
                }
            }
            PatternKind::And(a, b) | PatternKind::Or(a, b) => {
                walk(a, out);
                walk(b, out);
            }
            PatternKind::Recursive { positional, properties, designation, .. } => {
                for sub in positional.iter().chain(properties.iter()).flatten() {
                    walk(&sub.pattern, out);
                }
                if let Some(d) = designation {
                    of_designation(d, out);
                }
            }
            PatternKind::List { patterns, designation } => {
                patterns.iter().for_each(|p| walk(p, out));
                if let Some(d) = designation {
                    of_designation(d, out);
                }
            }
            PatternKind::Constant(_) | PatternKind::Type(_) | PatternKind::Relational { .. } | PatternKind::Discard => {}
        }
    }
    let mut out = Vec::new();
    walk(p, &mut out);
    out
}

// =========================================================================================
// The entry points
// =========================================================================================

/// Opens the pattern scope for an expression that has patterns, after [`check`]ing it; a
/// nested evaluation of the same text re-enters the scope its outermost evaluation opened.
pub(super) fn prepare(tree: &Expr, source: &str, frame: &FrameInfo, modules: &Modules) -> Result<Option<ScopeGuard>> {
    if !involves(tree) {
        return Ok(None);
    }
    if with_scope(source, |s| s.is_some()) {
        return Ok(Some(enter(source, Vec::new())));
    }
    let cx = Ctx { source, frame, modules };
    let declared = check(tree, &cx)?;
    Ok(Some(enter(source, declared)))
}

/// Whether the expression holds a pattern or a `switch` anywhere.
fn involves(e: &Expr) -> bool {
    if matches!(e.kind, ExprKind::IsPattern { .. } | ExprKind::Switch { .. }) {
        return true;
    }
    let mut found = false;
    each_child(e, &mut |c| found = found || involves(c));
    found
}

/// Every subexpression, left to right -- a pattern's constants included.
fn each_child(e: &Expr, f: &mut dyn FnMut(&Expr)) {
    match &e.kind {
        ExprKind::Literal(_)
        | ExprKind::Ident { .. }
        | ExprKind::PseudoVar(_)
        | ExprKind::This
        | ExprKind::Base
        | ExprKind::PredefinedType(_)
        | ExprKind::TypeOf(_)
        | ExprKind::SizeOf(_)
        | ExprKind::Default(_) => {}
        ExprKind::Member { receiver, .. } => f(receiver),
        ExprKind::Invoke { callee, args } => {
            f(callee);
            args.iter().for_each(|a| f(&a.value));
        }
        ExprKind::Index { receiver, args, .. } => {
            f(receiver);
            args.iter().for_each(|a| f(a));
        }
        ExprKind::Unary { operand, .. } | ExprKind::Cast { operand, .. } | ExprKind::As { operand, .. } | ExprKind::Is { operand, .. } => f(operand),
        ExprKind::Binary { left, right, .. } | ExprKind::Coalesce { left, right } => {
            f(left);
            f(right);
        }
        ExprKind::Conditional { condition, when_true, when_false } => {
            f(condition);
            f(when_true);
            f(when_false);
        }
        ExprKind::New { args, initializer, array_sizes, .. } => {
            array_sizes.iter().for_each(|a| f(a));
            args.iter().for_each(|a| f(&a.value));
            initializer.iter().for_each(|a| f(a));
        }
        ExprKind::NameOf(inner) | ExprKind::Checked(inner) | ExprKind::Unchecked(inner) | ExprKind::Paren(inner) => f(inner),
        ExprKind::Lambda { body, .. } => f(body),
        ExprKind::Tuple(elements) => elements.iter().for_each(|e| f(&e.value)),
        ExprKind::Interpolation(parts) => {
            for part in parts {
                if let InterpolationPart::Hole { expr, alignment, .. } = part {
                    f(expr);
                    if let Some(a) = alignment {
                        f(a);
                    }
                }
            }
        }
        ExprKind::Assign { target, value, .. } => {
            f(target);
            f(value);
        }
        ExprKind::IsPattern { operand, .. } => f(operand),
        ExprKind::Switch { governing, arms } => {
            f(governing);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    f(g);
                }
                f(&arm.value);
            }
        }
    }
}

/// The fold's leaf for what this module answers: `x is <pattern>`, `x is T` (whose name may
/// be a constant), a `switch` whose answer is a primitive, a read of a bound variable, and a
/// variable read on a path where it is unassigned. `None` for anything else.
pub(super) fn leaf(expr: &Expr, text: &str, frame: &FrameInfo, modules: &Modules) -> Option<FoldResult> {
    let cx = Ctx { source: text, frame, modules };
    let to_fold = |e: Error| match e {
        Error::Message(m) | Error::Unsupported(m) if !m.is_empty() => FoldError::Leaf(m),
        Error::Unsupported(_) => FoldError::NotPrimitive,
        other => super::leaf_failed(other),
    };
    match &expr.kind {
        ExprKind::IsPattern { operand, pattern } => {
            return Some(is_pattern(operand, pattern, &cx).map(|b| Operand::live(CsValue::Bool(b))).map_err(to_fold));
        }
        ExprKind::Is { operand, ty } => return Some(is_type(operand, ty, &cx).map(|b| Operand::live(CsValue::Bool(b))).map_err(to_fold)),
        ExprKind::Switch { governing, arms } => return Some(switch_operand(expr, governing, arms, &cx)),
        _ => {}
    }
    let declared = declared(text);
    if declared.is_empty() {
        return None;
    }
    let bound = bound(text);
    let unbound: Vec<&str> = declared.iter().map(String::as_str).filter(|n| bound.iter().all(|a| a.name != *n)).collect();
    // Only the fold's typing of a branch it will not take reaches a variable unassigned: C#'s
    // definite assignment ([`check`]) has already refused every other use.
    if let Some(name) = super::mentions(expr, &unbound) {
        return Some(Err(FoldError::Prim(PrimError::Unassigned(name.to_string()))));
    }
    let root = super::chain_root(expr)?;
    let arg = bound.iter().find(|a| a.name == root)?;
    if let (ExprKind::Ident { .. }, None) = (&expr.kind, &arg.value) {
        return Some(Err(FoldError::Leaf(format!(
            "'{root}' holds a '{}', which is read through its members ({root}.Member) and on its own only as a C# primitive",
            arg.type_name
        ))));
    }
    let mut leaves = LambdaLeaves::new(DebuggeeLeaves { text, frame, modules }, &bound, false);
    Some(leaves.leaf(expr))
}

/// `x is <pattern>`: bound, checked never to be impossible, then matched.
fn is_pattern(operand: &Expr, pattern: &Pattern, cx: &Ctx) -> Result<bool> {
    if matches!(unparen(operand).kind, ExprKind::Literal(Literal::Null)) {
        return Err(msg(CS8117.to_string()));
    }
    let input = binder::pattern_input(operand, cx.source, cx.frame, cx.modules)?;
    let subject = Subject::of_input(input, cx)?;
    let s = declared_static(operand, cx).unwrap_or_else(|| Static::standing_in(subject.runtime.as_ref(), &subject.runtime_name, cx.modules));
    let bound = bind(pattern, &s, cx)?;
    if s.kind != Kind::Unknown {
        let u = universe(&s);
        if Universe::is_empty(&u.domain(&bound)) {
            return Err(cs8518(&s));
        }
    }
    let names = designated(pattern);
    unbind(cx.source, &names);
    let mut binds = Vec::new();
    let matched = matches(&bound, &subject, cx, &mut binds)?;
    bind_all(cx.source, binds);
    Ok(matched)
}

/// `x is T` as written: a type test when `T` names a type, and the constant pattern it is
/// when it names a constant instead (`x is Color.Red`), as the compiler binds it.
fn is_type(operand: &Expr, ty: &TypeRef, cx: &Ctx) -> Result<bool> {
    match instantiate::type_from_ast(&TypeRef { nullable: false, ..ty.clone() }, cx.frame, cx.modules) {
        Ok(_) => binder::is_type_test(operand, ty, cx.source, cx.frame, cx.modules),
        Err(type_error) => {
            let Some(constant) = expr_of_type_ref(ty) else { return Err(type_error) };
            if let Ok(Named::Missing(_)) = named_constant(&constant, cx) {
                return Err(type_error);
            }
            let pattern = Pattern { kind: PatternKind::Constant(Box::new(constant)), span: ty.span };
            is_pattern(operand, &pattern, cx)
        }
    }
}

// =========================================================================================
// `switch` expressions
// =========================================================================================

/// An arm value's type, worked out without evaluating it.
#[derive(Clone)]
enum Typed {
    Null,
    Prim(CsType, Option<CsValue>),
    Named(Static),
    Unknown,
}

/// The type a `switch` answers at: its arms' best common type (§12.11, §12.6.3.15).
#[derive(Clone)]
enum Best {
    Prim(CsType),
    Named(Static),
    /// An arm is not typed here: a reference answer is shown as it is, a primitive refused.
    Unknown(String),
}

/// Bind every arm, refuse what C# refuses (an arm the ones before it cover, CS8510; no best
/// type, CS8506), then find the first arm that matches and whose guard holds.
fn choose<'s>(governing: &Expr, arms: &'s [SwitchArm], cx: &Ctx) -> Result<(&'s SwitchArm, Best)> {
    if matches!(unparen(governing).kind, ExprKind::Literal(Literal::Null)) {
        return Err(msg(CS8117.to_string()));
    }
    let input = binder::pattern_input(governing, cx.source, cx.frame, cx.modules)?;
    let subject = Subject::of_input(input, cx)?;
    let s = declared_static(governing, cx).unwrap_or_else(|| Static::standing_in(subject.runtime.as_ref(), &subject.runtime_name, cx.modules));
    let mut bound = Vec::with_capacity(arms.len());
    for arm in arms {
        bound.push(bind(&arm.pattern, &s, cx)?);
    }
    let u = universe(&s);
    let mut covered = u.empty();
    for (arm, b) in arms.iter().zip(&bound) {
        let d = u.domain(b);
        if u.subset(&d, &covered) && (s.kind != Kind::Unknown || u.subset(&u.full, &covered)) {
            return Err(msg(CS8510.to_string()));
        }
        if arm.guard.is_none() {
            covered = u.or(&covered, &d);
        }
    }
    let mut chosen = None;
    for (arm, b) in arms.iter().zip(&bound) {
        unbind(cx.source, &arm_scope(arm));
        let mut binds = Vec::new();
        if !matches(b, &subject, cx, &mut binds)? {
            continue;
        }
        bind_all(cx.source, binds);
        if let Some(guard) = &arm.guard {
            let mut leaves = DebuggeeLeaves { text: cx.source, frame: cx.frame, modules: cx.modules };
            match fold::fold(guard, &mut leaves) {
                Ok(op) if op.lifted => return Err(cs0029(&op.type_name(), "bool")),
                Ok(op) => match op.value {
                    CsValue::Bool(true) => {}
                    CsValue::Bool(false) => continue,
                    other => return Err(cs0029(other.ty().name(), "bool")),
                },
                Err(e) => return Err(fold_error(e, guard, cx)),
            }
        }
        chosen = Some(arm);
        break;
    }
    // Typed once the variables an arm may read are bound, so `s` in `_ when x is string s =>
    // s.Length` has its declared type; a typing failure is still the compiler's, whichever
    // arm was taken.
    let best = best_type(arms, &bound, cx)?;
    match chosen {
        Some(arm) => Ok((arm, best)),
        // The program's throw, typed (`EVALUATOR.md` section 8 question 4): no arm matched is
        // an answer, not a refusal. Raised by the interpreter, so there is no object to open.
        None => Err(Error::thrown(NO_ARM_TYPE, format!("{NO_ARM_TYPE}: {NO_ARM}"), None)),
    }
}

fn fold_error(e: FoldError, expr: &Expr, cx: &Ctx) -> Error {
    match e {
        // A division by zero in a guard or an arm is the program's throw; a compile error a refusal.
        FoldError::Prim(p) => p.into(),
        FoldError::Leaf(m) => msg(m),
        // A leaf (a call, a getter, a read through a null) threw: the whole switch threw it.
        FoldError::Thrown(t) => Error::Thrown(t),
        FoldError::NotPrimitive => not_built(expr.span.slice(cx.source).unwrap_or_default(), "it is not a C# primitive this evaluator computes with"),
    }
}

/// The variables each arm's pattern declares, with their types, for typing its value.
fn arm_vars(b: &Bound, out: &mut Vec<(String, Static)>) {
    match b {
        Bound::Declare { name, ty, inner } => {
            out.push((name.clone(), ty.clone()));
            arm_vars(inner, out);
        }
        Bound::Not(i) | Bound::Member { inner: i, .. } => arm_vars(i, out),
        Bound::And(a, b) | Bound::Or(a, b) => {
            arm_vars(a, out);
            arm_vars(b, out);
        }
        _ => {}
    }
}

fn chain_static(e: &Expr, vars: &[(String, Static)], cx: &Ctx) -> Option<Static> {
    let e = unparen(e);
    match &e.kind {
        ExprKind::Ident { name, type_args } if type_args.is_empty() => {
            if let Some((_, s)) = vars.iter().find(|(n, _)| n == name) {
                return Some(s.clone());
            }
        }
        ExprKind::Member { receiver, name, type_args, null_conditional: false } if type_args.is_empty() => {
            if super::chain_root(receiver).is_some_and(|r| vars.iter().any(|(n, _)| n == r)) {
                let owner = chain_static(receiver, vars, cx)?;
                let ty = binder::declared_member_type(owner.value().ty.as_ref()?, name, cx.modules)?;
                return Some(Static::of_type(&ty, cx.modules));
            }
        }
        _ => {}
    }
    if super::chain_root(e).is_some_and(|r| vars.iter().any(|(n, _)| n == r)) {
        return None;
    }
    binder::declared_type(e, cx.source, cx.frame, cx.modules).map(|t| Static::of_type(&t, cx.modules))
}

fn arm_type(e: &Expr, vars: &[(String, Static)], cx: &Ctx) -> Typed {
    let e = unparen(e);
    match &e.kind {
        ExprKind::Literal(Literal::Null) => return Typed::Null,
        ExprKind::Literal(lit) => {
            return match primitive::literal(lit) {
                Ok(v) => Typed::Prim(v.ty(), Some(v)),
                Err(_) => Typed::Unknown,
            }
        }
        ExprKind::Interpolation(_) => return Typed::Prim(CsType::String, None),
        ExprKind::IsPattern { .. } | ExprKind::Is { .. } => return Typed::Prim(CsType::Bool, None),
        _ => {}
    }
    if let Some(s) = chain_static(e, vars, cx) {
        return match s.kind {
            Kind::Prim(t) => Typed::Prim(t, None),
            _ => Typed::Named(s),
        };
    }
    let prims: Vec<(String, CsType)> = vars
        .iter()
        .filter_map(|(n, s)| match s.kind {
            Kind::Prim(t) => Some((n.clone(), t)),
            _ => None,
        })
        .collect();
    let leaf = |x: &Expr| {
        chain_static(x, vars, cx).and_then(|s| match s.kind {
            Kind::Prim(t) => Some(t),
            _ => None,
        })
    };
    match binder::expression_type(e, &prims, &leaf) {
        Some((t, c)) => Typed::Prim(t, c),
        None => Typed::Unknown,
    }
}

fn best_type(arms: &[SwitchArm], bound: &[Bound], cx: &Ctx) -> Result<Best> {
    let mut typed = Vec::with_capacity(arms.len());
    let outer = bound_types(cx.source);
    for (arm, b) in arms.iter().zip(bound) {
        let mut vars = Vec::new();
        arm_vars(b, &mut vars);
        for (name, ty) in &outer {
            if vars.iter().all(|(n, _)| n != name) {
                vars.push((name.clone(), ty.clone()));
            }
        }
        typed.push(arm_type(&arm.value, &vars, cx));
    }
    if let Some(i) = typed.iter().position(|t| matches!(t, Typed::Unknown)) {
        return Ok(Best::Unknown(arms[i].value.span.slice(cx.source).unwrap_or_default().to_string()));
    }
    let has_null = typed.iter().any(|t| matches!(t, Typed::Null));
    let known: Vec<&Typed> = typed.iter().filter(|t| !matches!(t, Typed::Null)).collect();
    if known.is_empty() {
        return Err(msg(CS8506.to_string()));
    }
    if known.iter().all(|t| matches!(t, Typed::Prim(..))) {
        let reaches = |t: &Typed, to: CsType| match t {
            Typed::Prim(from, constant) => {
                *from == to || primitive::implicit_numeric_conversion(*from, to) || constant.as_ref().is_some_and(|c| primitive::constant_converts(c, to))
            }
            _ => false,
        };
        for candidate in &known {
            let Typed::Prim(to, _) = candidate else { continue };
            if known.iter().all(|t| reaches(t, *to)) && (!has_null || *to == CsType::String) {
                return Ok(Best::Prim(*to));
            }
        }
        return Err(msg(CS8506.to_string()));
    }
    let as_static = |t: &Typed| match t {
        Typed::Named(s) => Some(s.clone()),
        Typed::Prim(p, _) => Some(Static::of_prim(*p, cx.modules)),
        _ => None,
    };
    let statics: Vec<Static> = known.iter().filter_map(|t| as_static(t)).collect();
    for candidate in &statics {
        if has_null && !candidate.nullable() {
            continue;
        }
        if statics.iter().all(|s| s.name == candidate.name || converts(s, candidate, cx) == Some(true)) {
            return Ok(match candidate.kind {
                Kind::Prim(p) => Best::Prim(p),
                _ => Best::Named(candidate.clone()),
            });
        }
    }
    Err(msg(CS8506.to_string()))
}

/// An evaluated arm's answer as a C# primitive, if it is one.
fn primitive_answer(r: &Result<ComPtr<ICorDebugValue>>, cx: &Ctx) -> Option<CsValue> {
    match r {
        Ok(v) => super::primitive_of(v, cx.modules, cx.frame),
        Err(Error::Synthetic { value, type_name }) => {
            if value == "null" {
                return Some(CsValue::Null);
            }
            if type_name == "string" {
                return super::string_literal(value).map(CsValue::String);
            }
            super::parse_primitive(value, type_name)
        }
        Err(_) => None,
    }
}

/// A `switch` that is the whole expression: the chosen arm evaluated as any expression is
/// -- a live value stays live -- and answered at the switch's type.
pub(super) fn root(tree: &Expr, source: &str, frame: &FrameInfo, modules: &Modules) -> Option<Result<ComPtr<ICorDebugValue>>> {
    let ExprKind::Switch { governing, arms } = &unparen(tree).kind else { return None };
    let cx = Ctx { source, frame, modules };
    let quoted = tree.span.slice(source).unwrap_or(source);
    Some((|| {
        let (arm, best) = choose(governing, arms, &cx)?;
        let answer = arm_value(&arm.value, &cx);
        unbind(source, &arm_scope(arm));
        match best {
            Best::Prim(CsType::String) => match primitive_answer(&answer, &cx) {
                Some(CsValue::Null) => Err(Error::Synthetic { value: "null".into(), type_name: "string".into() }),
                _ => answer,
            },
            Best::Prim(t) => match primitive_answer(&answer, &cx) {
                Some(v) if v != CsValue::Null => Err(super::synthetic(&primitive::convert(&v, t)?)),
                _ => answer,
            },
            Best::Named(s) => match answer {
                Err(Error::Synthetic { value, .. }) if value == "null" => Err(Error::Synthetic { value: "null".into(), type_name: s.name }),
                other => other,
            },
            Best::Unknown(arm_text) => match primitive_answer(&answer, &cx) {
                Some(CsValue::String(_)) | None => answer,
                Some(_) => Err(not_built(
                    quoted,
                    &format!("a switch answers at its arms' best common type, and the arm '{arm_text}' is not typed here"),
                )),
            },
        }
    })())
}

/// The chosen arm's value: a chain rooted at a variable its pattern bound is walked from the
/// bound value, anything else that reads a bound variable is folded, and the rest is
/// evaluated as a whole expression is.
fn arm_value(value: &Expr, cx: &Ctx) -> Result<ComPtr<ICorDebugValue>> {
    let bound = bound(cx.source);
    let names: Vec<&str> = bound.iter().map(|a| a.name.as_str()).collect();
    let quoted = value.span.slice(cx.source).unwrap_or_default();
    if let Some(arg) = super::chain_root(value).and_then(|r| bound.iter().find(|a| a.name == r)) {
        if let (Some(live), true) = (&arg.live, super::phase1_chain(value, cx.source).is_ok()) {
            return super::evaluate_chain_from(live, value, cx.source, cx.frame, cx.modules);
        }
    }
    if super::mentions(value, &names).is_some() {
        let mut leaves = DebuggeeLeaves { text: cx.source, frame: cx.frame, modules: cx.modules };
        return match fold::fold(value, &mut leaves) {
            Ok(op) => Err(super::folded(&op)),
            Err(e) => Err(fold_error(e, value, cx)),
        };
    }
    super::evaluate_in(value, cx.source, quoted, cx.frame, cx.modules)
}

/// A `switch` inside a larger expression, which the fold computes with: its chosen arm
/// folded and converted to the switch's type.
fn switch_operand(expr: &Expr, governing: &Expr, arms: &[SwitchArm], cx: &Ctx) -> FoldResult {
    let (arm, best) = choose(governing, arms, cx).map_err(super::leaf_failed)?;
    let mut leaves = DebuggeeLeaves { text: cx.source, frame: cx.frame, modules: cx.modules };
    let op = fold::fold(&arm.value, &mut leaves);
    unbind(cx.source, &arm_scope(arm));
    let op = op?;
    if op.lifted {
        return Err(FoldError::NotPrimitive);
    }
    match best {
        Best::Prim(CsType::String) => Ok(if op.value == CsValue::Null { Operand::null_string() } else { Operand::live(op.value) }),
        Best::Prim(t) => Ok(Operand::live(primitive::convert(&op.value, t)?)),
        Best::Named(_) => Err(FoldError::NotPrimitive),
        Best::Unknown(arm_text) => Err(FoldError::Leaf(format!(
            "'{}' is not evaluated: a switch answers at its arms' best common type, and the arm '{arm_text}' is not typed here",
            expr.span.slice(cx.source).unwrap_or_default()
        ))),
    }
}

// =========================================================================================
// Scope and definite assignment (C# §9.4.4), before anything is evaluated
// =========================================================================================

struct Decl {
    name: String,
    span: Span,
    scope: usize,
}

/// `None` is the unreachable state, in which every variable is definitely assigned.
type State = Option<BTreeSet<usize>>;

fn join(a: State, b: State) -> State {
    match (a, b) {
        (None, x) | (x, None) => x,
        (Some(a), Some(b)) => Some(a.intersection(&b).copied().collect()),
    }
}

fn add(s: &State, vars: &BTreeSet<usize>) -> State {
    s.as_ref().map(|s| s.union(vars).copied().collect())
}

/// What a pattern assigns: when it matches, when it does not, and whether either is
/// impossible.
struct PatInfo {
    t: BTreeSet<usize>,
    f: BTreeSet<usize>,
    irrefutable: bool,
    never: bool,
}

struct Checker<'a, 'b> {
    cx: &'a Ctx<'b>,
    collecting: bool,
    decls: Vec<Decl>,
    parents: Vec<Option<usize>>,
    current: usize,
    /// Scopes opened so far in this pass, so the second pass opens the same ones.
    opened: usize,
    frame_names: Vec<String>,
    lambda_params: Vec<String>,
}

/// C#'s scope and definite-assignment rules for the variables the expression's patterns
/// declare: refuses CS0128, CS0136, CS8780 (first pass, collecting), then CS0841 and CS0165
/// (second pass, with every declaration known). Answers every declared name.
fn check(tree: &Expr, cx: &Ctx) -> Result<Vec<String>> {
    let frame_names = frames::locals(cx.frame, cx.modules)
        .map(|l| l.into_iter().map(|(n, _)| n).filter(|n| n != "this" && !n.starts_with('$')).collect())
        .unwrap_or_default();
    let mut c = Checker { cx, collecting: true, decls: Vec::new(), parents: vec![None], current: 0, opened: 0, frame_names, lambda_params: Vec::new() };
    c.value(tree, Some(BTreeSet::new()))?;
    c.collecting = false;
    c.current = 0;
    c.opened = 0;
    c.value(tree, Some(BTreeSet::new()))?;
    let mut names: Vec<String> = c.decls.iter().map(|d| d.name.clone()).collect();
    names.dedup();
    Ok(names)
}

impl Checker<'_, '_> {
    fn open(&mut self) -> usize {
        let previous = self.current;
        self.opened += 1;
        if self.collecting {
            self.parents.push(Some(previous));
        }
        self.current = self.opened;
        previous
    }

    fn ancestors(&self, mut scope: usize) -> Vec<usize> {
        let mut out = vec![scope];
        while let Some(Some(p)) = self.parents.get(scope) {
            out.push(*p);
            scope = *p;
        }
        out
    }

    fn designation(&mut self, d: &Designation, permit: bool) -> Result<BTreeSet<usize>> {
        let mut out = BTreeSet::new();
        match d {
            Designation::Discard(_) => {}
            Designation::Parenthesized(parts) => {
                for part in parts {
                    out.extend(self.designation(part, permit)?);
                }
            }
            Designation::Single { name, span } => {
                if !permit {
                    return Err(msg(CS8780.to_string()));
                }
                if self.collecting {
                    let here = self.ancestors(self.current);
                    for d in &self.decls {
                        if d.name != *name {
                            continue;
                        }
                        if d.scope == self.current {
                            return Err(msg(format!("A local variable or function named '{name}' is already defined in this scope")));
                        }
                        if here.contains(&d.scope) || self.ancestors(d.scope).contains(&self.current) {
                            return Err(cs0136(name));
                        }
                    }
                    if self.frame_names.contains(name) || self.lambda_params.contains(name) {
                        return Err(cs0136(name));
                    }
                    self.decls.push(Decl { name: name.clone(), span: *span, scope: self.current });
                }
                if let Some(i) = self.decls.iter().position(|d| d.span == *span) {
                    out.insert(i);
                }
            }
        }
        Ok(out)
    }

    fn use_name(&self, name: &str, span: Span, s: &State) -> Result<()> {
        if self.collecting {
            return Ok(());
        }
        let visible = self.ancestors(self.current);
        let Some((i, d)) = self
            .decls
            .iter()
            .enumerate()
            .filter(|(_, d)| d.name == name && visible.contains(&d.scope))
            .max_by_key(|(_, d)| visible.iter().position(|v| *v == d.scope).map(|p| usize::MAX - p))
        else {
            // Declared only in a scope this use is outside of -- another `switch` arm, a
            // lambda's body -- and nothing of the frame by that name either.
            if self.decls.iter().any(|d| d.name == name) && !self.frame_names.iter().any(|n| n == name) {
                return Err(msg(format!("The name '{name}' does not exist in the current context")));
            }
            return Ok(());
        };
        if d.span.start > span.start {
            return Err(msg(format!("Cannot use local variable '{name}' before it is declared")));
        }
        if let Some(assigned) = s {
            if !assigned.contains(&i) {
                return Err(msg(format!("Use of unassigned local variable '{name}'")));
            }
        }
        Ok(())
    }

    fn value(&mut self, e: &Expr, s: State) -> Result<State> {
        use csharp_expr::ast::UnaryOp;
        match &e.kind {
            ExprKind::Paren(inner) => self.value(inner, s),
            ExprKind::Ident { name, type_args } if type_args.is_empty() => {
                self.use_name(name, e.span, &s)?;
                Ok(s)
            }
            ExprKind::Binary { op: BinaryOp::LogicalAnd | BinaryOp::LogicalOr, .. }
            | ExprKind::Unary { op: UnaryOp::Not, .. }
            | ExprKind::IsPattern { .. } => {
                let (t, f) = self.cond(e, s)?;
                Ok(join(t, f))
            }
            ExprKind::Binary { op: BinaryOp::Equal | BinaryOp::NotEqual, left, right } if bool_literal(left).or(bool_literal(right)).is_some() => {
                let _ = (left, right);
                let (t, f) = self.cond(e, s)?;
                Ok(join(t, f))
            }
            ExprKind::Conditional { condition, when_true, when_false } => {
                let (t, f) = self.cond(condition, s)?;
                let a = self.value(when_true, t)?;
                let b = self.value(when_false, f)?;
                Ok(join(a, b))
            }
            ExprKind::Switch { governing, arms } => {
                let s1 = self.value(governing, s)?;
                let st = declared_static(governing, self.cx);
                for arm in arms {
                    let previous = self.open();
                    let info = self.pattern(&arm.pattern, &st, true, true)?;
                    let mut state = if info.never { None } else { add(&s1, &info.t) };
                    if let Some(guard) = &arm.guard {
                        state = self.cond(guard, state)?.0;
                    }
                    self.value(&arm.value, state)?;
                    self.current = previous;
                }
                Ok(s1)
            }
            ExprKind::Lambda { parameters, body } => {
                if !self.collecting {
                    let here = self.ancestors(self.current);
                    for p in parameters {
                        if self.decls.iter().any(|d| d.name == p.name && here.contains(&d.scope)) {
                            return Err(cs0136(&p.name));
                        }
                    }
                }
                let added = parameters.len();
                self.lambda_params.extend(parameters.iter().map(|p| p.name.clone()));
                let previous = self.open();
                let r = self.value(body, s.clone());
                self.current = previous;
                self.lambda_params.truncate(self.lambda_params.len() - added);
                r?;
                Ok(s)
            }
            ExprKind::NameOf(_) => Ok(s),
            _ => {
                let mut state = s;
                let mut failure = None;
                each_child(e, &mut |child| {
                    if failure.is_some() {
                        return;
                    }
                    match self.value(child, state.clone()) {
                        Ok(next) => state = next,
                        Err(err) => failure = Some(err),
                    }
                });
                match failure {
                    Some(err) => Err(err),
                    None => Ok(state),
                }
            }
        }
    }

    fn cond(&mut self, e: &Expr, s: State) -> Result<(State, State)> {
        use csharp_expr::ast::UnaryOp;
        match &e.kind {
            ExprKind::Paren(inner) => self.cond(inner, s),
            ExprKind::Unary { op: UnaryOp::Not, operand } => {
                let (t, f) = self.cond(operand, s)?;
                Ok((f, t))
            }
            ExprKind::Binary { op: BinaryOp::LogicalAnd, left, right } => {
                let (t1, f1) = self.cond(left, s)?;
                let (t2, f2) = self.cond(right, t1)?;
                Ok((t2, join(f1, f2)))
            }
            ExprKind::Binary { op: BinaryOp::LogicalOr, left, right } => {
                let (t1, f1) = self.cond(left, s)?;
                let (t2, f2) = self.cond(right, f1)?;
                Ok((join(t1, t2), f2))
            }
            // C# 10: `e == true` and its kin carry `e`'s states.
            ExprKind::Binary { op: op @ (BinaryOp::Equal | BinaryOp::NotEqual), left, right } if bool_literal(left).or(bool_literal(right)).is_some() => {
                let (other, literal) = match bool_literal(left) {
                    Some(b) => (right, b),
                    None => (left, bool_literal(right).unwrap_or(true)),
                };
                let (t, f) = self.cond(other, s)?;
                Ok(if (*op == BinaryOp::Equal) == literal { (t, f) } else { (f, t) })
            }
            ExprKind::Literal(Literal::Bool(true)) => Ok((s, None)),
            ExprKind::Literal(Literal::Bool(false)) => Ok((None, s)),
            ExprKind::IsPattern { operand, pattern } => {
                let s1 = self.value(operand, s)?;
                let st = declared_static(operand, self.cx);
                let info = self.pattern(pattern, &st, true, true)?;
                let t = if info.never { None } else { add(&s1, &info.t) };
                let f = if info.irrefutable { None } else { add(&s1, &info.f) };
                Ok((t, f))
            }
            ExprKind::Conditional { condition, when_true, when_false } => {
                let (tc, fc) = self.cond(condition, s)?;
                let (t1, f1) = self.cond(when_true, tc)?;
                let (t2, f2) = self.cond(when_false, fc)?;
                Ok((join(t1, t2), join(f1, f2)))
            }
            _ => {
                let s1 = self.value(e, s)?;
                Ok((s1.clone(), s1))
            }
        }
    }

    /// `top` while only `not` and parentheses enclose the pattern: a variable may be declared
    /// under a `not` there and nowhere else, and never under an `or` (CS8780).
    fn pattern(&mut self, p: &Pattern, st: &Option<Static>, top: bool, permit: bool) -> Result<PatInfo> {
        let none = || PatInfo { t: BTreeSet::new(), f: BTreeSet::new(), irrefutable: false, never: false };
        Ok(match &p.kind {
            PatternKind::Paren(inner) => self.pattern(inner, st, top, permit)?,
            PatternKind::Not(inner) => {
                let r = self.pattern(inner, st, top, permit && top)?;
                PatInfo { t: r.f, f: r.t, irrefutable: r.never, never: r.irrefutable }
            }
            PatternKind::And(a, b) => {
                let x = self.pattern(a, st, false, permit)?;
                let y = self.pattern(b, st, false, permit)?;
                PatInfo {
                    t: x.t.union(&y.t).copied().collect(),
                    f: x.f.intersection(&y.f).copied().collect(),
                    irrefutable: x.irrefutable && y.irrefutable,
                    never: x.never || y.never,
                }
            }
            PatternKind::Or(a, b) => {
                let x = self.pattern(a, st, false, false)?;
                let y = self.pattern(b, st, false, false)?;
                PatInfo {
                    t: x.t.intersection(&y.t).copied().collect(),
                    f: x.f.union(&y.f).copied().collect(),
                    irrefutable: x.irrefutable || y.irrefutable,
                    never: x.never && y.never,
                }
            }
            PatternKind::Declaration { ty, designation } => {
                let t = self.designation(designation, permit)?;
                PatInfo { t, irrefutable: self.irrefutable_type(st, ty), ..none() }
            }
            PatternKind::Var(designation) => PatInfo { t: self.designation(designation, permit)?, irrefutable: true, ..none() },
            PatternKind::Discard => PatInfo { irrefutable: true, ..none() },
            PatternKind::Type(ty) => PatInfo { irrefutable: self.irrefutable_type(st, ty), ..none() },
            PatternKind::Recursive { ty, positional, properties, designation } => {
                let mut t = BTreeSet::new();
                let mut any_sub = false;
                for sub in positional.iter().chain(properties.iter()).flatten() {
                    any_sub = true;
                    t.extend(self.pattern(&sub.pattern, &None, false, permit)?.t);
                }
                if let Some(d) = designation {
                    t.extend(self.designation(d, permit)?);
                }
                let irrefutable = !any_sub
                    && match ty {
                        Some(ty) => self.irrefutable_type(st, ty),
                        None => st.as_ref().is_some_and(|s| !s.nullable() && s.kind != Kind::Unknown),
                    };
                PatInfo { t, irrefutable, ..none() }
            }
            PatternKind::List { patterns, designation } => {
                let mut t = BTreeSet::new();
                for sub in patterns {
                    t.extend(self.pattern(sub, &None, false, permit)?.t);
                }
                if let Some(d) = designation {
                    t.extend(self.designation(d, permit)?);
                }
                PatInfo { t, ..none() }
            }
            PatternKind::Slice(inner) => match inner {
                Some(i) => {
                    let r = self.pattern(i, &None, false, permit)?;
                    PatInfo { t: r.t, ..none() }
                }
                None => none(),
            },
            PatternKind::Constant(_) | PatternKind::Relational { .. } => none(),
        })
    }

    /// A type test every value of the input passes: a non-nullable value type that converts
    /// to it. What makes `test_int is int i || i == 1` definitely assigned (the `false` branch
    /// cannot be taken).
    fn irrefutable_type(&self, st: &Option<Static>, ty: &TypeRef) -> bool {
        let Some(s) = st else { return false };
        if s.nullable() || s.kind == Kind::Unknown || ty.nullable {
            return false;
        }
        match instantiate::type_from_ast(ty, self.cx.frame, self.cx.modules) {
            Ok(t) => converts(s, &Static::of_type(&t, self.cx.modules), self.cx) == Some(true),
            Err(_) => false,
        }
    }
}

fn cs0136(name: &str) -> Error {
    msg(format!(
        "A local or parameter named '{name}' cannot be declared in this scope because that name is used in an enclosing local scope to define a local or parameter"
    ))
}

fn bool_literal(e: &Expr) -> Option<bool> {
    match &unparen(e).kind {
        ExprKind::Literal(Literal::Bool(b)) => Some(*b),
        _ => None,
    }
}
