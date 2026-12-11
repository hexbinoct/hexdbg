//! C# 10.5.4, a user-defined implicit conversion, for an assignment (`setVariable`,
//! `setExpression`): which `op_Implicit` an assignment of a value of type `S` to a target of
//! type `T` runs, when no standard conversion from `S` to `T` exists. Only the choice is
//! made here; the session makes the call in the program and stores what it returns
//! (`EVALUATOR.md` section 8 question 10, "a user-defined conversion in a set").
//!
//! The algorithm is the specification's, over types named as C# names them:
//!
//! 1. `D`: `S` and its base classes, and `T` -- each where it is a class or a struct of the
//!    program's own (a primitive, `string`, `object` and `decimal` declare no conversion the
//!    language does not already treat as predefined).
//! 2. `U`: the `op_Implicit` operators the types in `D` declare that convert from a type
//!    encompassing `S` to a type encompassed by `T` ("A encompasses B": a standard implicit
//!    conversion from B to A exists).
//! 3. `SX`: `S` if an operator in `U` converts from it, else the most encompassed source type;
//!    `TX`: `T` if one converts to it, else the most encompassing target type.
//! 4. Exactly one operator from `SX` to `TX`, or the conversion is ambiguous.
//!
//! Standard implicit conversions are identity, the implicit numeric ones (10.2.3, `decimal`
//! included), an implicit constant conversion of an `int` literal (10.2.11), an implicit
//! reference conversion to a base class or `object`, boxing to `object`, and the implicit
//! nullable conversions over identity and the numeric ones (10.2.6: `S` to `T?` and `S?` to
//! `T?`), so an operator's result reaches a nullable target -- `double? d = testClass` runs
//! `op_Implicit(TestImplicitCast1) : int` and wraps the `int` widened to `double` (added
//! 2026-12-11; refused before, where C# accepts it). Not considered: interfaces, and a nullable
//! *source* of the program's own struct type (`S0` of the specification, with its lifted
//! operators) -- an operator that needs either is not found, and the assignment keeps the
//! sentence it had.

use icordebug::*;

use super::getter::{setter_param, Setter};
use crate::module::{Module, Modules};
use crate::types;
use crate::Result;

/// A user-defined conversion operator: the call, and the types it converts between.
pub struct Operator {
    /// The call, as a setter with no receiver is made: `Ns.Type.op_Implicit`, its one
    /// parameter, and how an argument of that type is passed.
    pub call: Setter,
    pub from: String,
    pub to: String,
    /// The operator as the interpreter names a method (`memory::method_id`'s two halves):
    /// an operand's conversion inside an operator expression is interpreted, not made in
    /// the program, because what it builds is an intermediate (`binder::user_operator`).
    pub module_idx: usize,
    pub token: u32,
}

/// What an assignment converts from: the value's type by C# name, its base classes (for a
/// class), and its value where it is an `int` constant (a literal), for 10.2.11.
pub struct SourceType {
    pub name: String,
    pub bases: Vec<String>,
    pub constant: Option<i128>,
}

/// Whether a type may declare a user-defined conversion: anything but the types C# treats
/// as built in.
pub fn user_type(name: &str) -> bool {
    !(numeric_et(name).is_some() || matches!(name, "bool" | "decimal" | "string" | "object" | "dynamic" | "void") || name.ends_with('?') || name.ends_with(']'))
}

/// The `op_Implicit` operators a type declares. A generic type's are not looked at (the
/// operator's signature would need the type's arguments, which an assignment's target
/// carries and nothing here reads yet).
pub fn implicit_operators(module: &Module, td: u32, modules: &Modules) -> Result<Vec<Operator>> {
    let mut out = Vec::new();
    if !module.metadata.generic_param_names(td).unwrap_or_default().is_empty() {
        return Ok(out);
    }
    const MD_STATIC: u32 = 0x0010;
    let owner = module.metadata.type_def_full_name(td)?;
    let module_idx = modules.iter().find(|(_, m)| std::ptr::eq(*m, module)).map_or(usize::MAX, |(i, _)| i);
    for token in module.metadata.enum_methods(td)? {
        let Ok(props) = module.metadata.method_props(token) else { continue };
        if props.name != "op_Implicit" || props.attrs & MD_STATIC == 0 || props.attrs & mdSpecialName == 0 {
            continue;
        }
        if types::method_arg_count(&props.signature) != Some(1) {
            continue;
        }
        let Some((_, params)) = types::method_sig_shapes(&module.metadata, &props.signature) else { continue };
        let Some(shape) = params.first().copied() else { continue };
        let from = types::method_param_types(&module.metadata, &props.signature, &[], &[]).into_iter().next().unwrap_or_default();
        let to = types::method_return_type_name(&module.metadata, &props.signature, &[], &[]);
        let param = setter_param(module, shape, &from, &[], modules);
        let call = Setter { name: format!("{owner}.op_Implicit"), function: module.function(token)?, type_args: Vec::new(), receiver: None, param, param_name: from.clone() };
        out.push(Operator { call, from, to, module_idx, token });
    }
    Ok(out)
}

/// The operator an assignment from `source` to `target` (a C# type name) runs, from the
/// operators the types in `D` declare. `Ok(None)`: none applies. `Err`: more than one does,
/// and C#'s CS0457 is the answer.
pub fn choose(mut operators: Vec<Operator>, source: &SourceType, target: &str) -> std::result::Result<Option<Operator>, String> {
    let pairs: Vec<(&str, &str)> = operators.iter().map(|op| (op.from.as_str(), op.to.as_str())).collect();
    Ok(choose_among(&pairs, source, target)?.map(|i| operators.swap_remove(i)))
}

/// `choose` over `(from, to)` pairs: the index of the one that applies.
fn choose_among(ops: &[(&str, &str)], source: &SourceType, target: &str) -> std::result::Result<Option<usize>, String> {
    let applicable: Vec<usize> = (0..ops.len()).filter(|&i| standard(source, ops[i].0) && standard(&named(ops[i].1), target)).collect();
    if applicable.is_empty() {
        return Ok(None);
    }
    let ambiguous = |among: &[usize]| {
        let names: Vec<String> = among.iter().take(2).map(|&i| format!("'implicit operator {}({})'", ops[i].1, ops[i].0)).collect();
        format!("Ambiguous user defined conversions {} when converting from '{}' to '{target}'", names.join(" and "), source.name)
    };
    let sx = if applicable.iter().any(|&i| ops[i].0 == source.name) {
        source.name.clone()
    } else {
        match most(applicable.iter().map(|&i| ops[i].0), |a, b| standard(&named(a), b)) {
            Some(x) => x,
            None => return Err(ambiguous(&applicable)),
        }
    };
    let tx = if applicable.iter().any(|&i| ops[i].1 == target) {
        target.to_string()
    } else {
        match most(applicable.iter().map(|&i| ops[i].1), |a, b| standard(&named(b), a)) {
            Some(x) => x,
            None => return Err(ambiguous(&applicable)),
        }
    };
    let chosen: Vec<usize> = applicable.into_iter().filter(|&i| ops[i].0 == sx && ops[i].1 == tx).collect();
    match chosen.as_slice() {
        [one] => Ok(Some(*one)),
        [] => Err(format!("cannot convert '{}' to '{target}': no single user-defined conversion from '{sx}' to '{tx}'", source.name)),
        _ => Err(ambiguous(&chosen)),
    }
}

/// The one of `types` that `beats` every other one (the most encompassed source type, the
/// most encompassing target type), if there is exactly one such.
fn most<'a>(types: impl Iterator<Item = &'a str>, beats: impl Fn(&str, &str) -> bool) -> Option<String> {
    let mut distinct: Vec<&str> = Vec::new();
    for t in types {
        if !distinct.contains(&t) {
            distinct.push(t);
        }
    }
    let winners: Vec<&&str> = distinct.iter().filter(|x| distinct.iter().all(|y| x == &y || beats(x, y))).collect();
    (winners.len() == 1).then(|| winners[0].to_string())
}

fn named(name: &str) -> SourceType {
    SourceType { name: name.to_string(), bases: Vec::new(), constant: None }
}

/// Whether a standard implicit conversion from `from` to `to` exists.
pub fn standard(from: &SourceType, to: &str) -> bool {
    if from.name == to || to == "object" {
        return true;
    }
    // 10.2.6, the implicit nullable conversions: for each predefined implicit identity or
    // numeric conversion from a non-nullable value type `S` to `T`, both `S` to `T?` and
    // `S?` to `T?`. Never `S?` to `T`, and never a reference conversion into a `T?`.
    if let Some(under) = to.strip_suffix('?') {
        let inner = match from.name.strip_suffix('?') {
            Some(s) => SourceType { name: s.to_string(), bases: Vec::new(), constant: None },
            None => SourceType { name: from.name.clone(), bases: Vec::new(), constant: from.constant },
        };
        return inner.name == under || ((numeric_et(under).is_some() || under == "decimal") && standard(&inner, under));
    }
    if from.name.ends_with('?') {
        return false;
    }
    if from.bases.iter().any(|b| b == to) {
        return true;
    }
    if to == "decimal" {
        return numeric_et(&from.name).is_some_and(|et| !matches!(et, ELEMENT_TYPE_R4 | ELEMENT_TYPE_R8));
    }
    match (numeric_et(&from.name), numeric_et(to)) {
        (Some(f), Some(t)) => {
            crate::values::implicit_numeric(f, t) || (f == ELEMENT_TYPE_I4 && from.constant.is_some_and(|v| constant_fits(v, t)))
        }
        _ => false,
    }
}

/// 10.2.11: an `int` constant converts to `sbyte`, `byte`, `short`, `ushort`, `uint` or
/// `ulong` when it is within that type's range.
fn constant_fits(v: i128, to: u32) -> bool {
    let (min, max): (i128, i128) = match to {
        ELEMENT_TYPE_I1 => (i8::MIN.into(), i8::MAX.into()),
        ELEMENT_TYPE_U1 => (0, u8::MAX.into()),
        ELEMENT_TYPE_I2 => (i16::MIN.into(), i16::MAX.into()),
        ELEMENT_TYPE_U2 => (0, u16::MAX.into()),
        ELEMENT_TYPE_U4 => (0, u32::MAX.into()),
        ELEMENT_TYPE_U8 => (0, u64::MAX.into()),
        _ => return false,
    };
    (min..=max).contains(&v)
}

/// The element type of a numeric type (`char` included) by its C# name.
fn numeric_et(name: &str) -> Option<u32> {
    Some(match name {
        "char" => ELEMENT_TYPE_CHAR,
        "sbyte" => ELEMENT_TYPE_I1,
        "byte" => ELEMENT_TYPE_U1,
        "short" => ELEMENT_TYPE_I2,
        "ushort" => ELEMENT_TYPE_U2,
        "int" => ELEMENT_TYPE_I4,
        "uint" => ELEMENT_TYPE_U4,
        "long" => ELEMENT_TYPE_I8,
        "ulong" => ELEMENT_TYPE_U8,
        "float" => ELEMENT_TYPE_R4,
        "double" => ELEMENT_TYPE_R8,
        "nint" => ELEMENT_TYPE_I,
        "nuint" => ELEMENT_TYPE_U,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The choice without the calls: `(from, to)` pairs stand for operators.
    fn pick(ops: &[(&str, &str)], source: SourceType, target: &str) -> std::result::Result<Option<(String, String)>, String> {
        Ok(choose_among(ops, &source, target)?.map(|i| (ops[i].0.to_string(), ops[i].1.to_string())))
    }

    const C1: &str = "VSCodeTestVariables.TestImplicitCast1";

    /// `nc-variables`' `TestImplicitCast1`: from `char`, `int` and `decimal`, to `int` and
    /// `decimal`. What C# picks for each assignment the scenario makes.
    #[test]
    fn the_scenarios_assignments_pick_csharps_operator() {
        let ops = [("char", C1), ("int", C1), ("decimal", C1), (C1, "int"), (C1, "decimal")];
        let into = |name: &str, constant: Option<i128>| pick(&ops, SourceType { name: name.into(), bases: vec![], constant }, C1).unwrap().map(|(f, _)| f);
        assert_eq!(into("char", None).as_deref(), Some("char"));
        assert_eq!(into("byte", None).as_deref(), Some("int"));
        assert_eq!(into("int", Some(5)).as_deref(), Some("int"));
        assert_eq!(into("uint", None).as_deref(), Some("decimal"));
        assert_eq!(into("long", None).as_deref(), Some("decimal"));
        assert_eq!(into("ulong", None).as_deref(), Some("decimal"));
        assert_eq!(into("decimal", None).as_deref(), Some("decimal"));
        assert_eq!(into("float", None), None);
        assert_eq!(into("double", None), None);
        assert_eq!(into("bool", None), None);
        assert_eq!(into("string", None), None);
        let from = |target: &str| pick(&ops, SourceType { name: C1.into(), bases: vec![], constant: None }, target).unwrap().map(|(_, t)| t);
        assert_eq!(from("int").as_deref(), Some("int"));
        assert_eq!(from("decimal").as_deref(), Some("decimal"));
        assert_eq!(from("float").as_deref(), Some("int"));
        assert_eq!(from("long").as_deref(), Some("int"));
        assert_eq!(from("short"), None);
    }

    /// A derived class converts through its base's operator; `object` and a base class are
    /// standard (reference) conversions, not user-defined ones.
    #[test]
    fn a_reference_conversion_reaches_a_base_classs_operator() {
        let derived = SourceType { name: "N.Derived".into(), bases: vec!["N.Base".into()], constant: None };
        assert!(standard(&derived, "N.Base"));
        assert!(standard(&derived, "object"));
        assert_eq!(pick(&[("N.Base", "int")], derived, "long").unwrap(), Some(("N.Base".into(), "int".into())));
    }

    /// Two operators neither of which is better: ambiguous, never a guess.
    #[test]
    fn two_unrelated_sources_are_ambiguous() {
        let ops = [("short", "N.T"), ("ushort", "N.T")];
        assert!(pick(&ops, SourceType { name: "byte".into(), bases: vec![], constant: None }, "N.T").is_err());
    }

    /// 10.2.6 inside 10.5.4: a user-defined conversion's result reaches a nullable target
    /// through an implicit nullable conversion. `nc-variables`' `varNullableDouble =
    /// testClass` (C# stores 12; refused here until 2026-12-11), and the lifts that are and
    /// are not standard.
    #[test]
    fn an_operators_result_reaches_a_nullable_target() {
        let ops = [("char", C1), ("int", C1), ("decimal", C1), (C1, "int"), (C1, "decimal")];
        let from = |target: &str| pick(&ops, SourceType { name: C1.into(), bases: vec![], constant: None }, target).unwrap().map(|(_, t)| t);
        assert_eq!(from("double?").as_deref(), Some("int"));
        assert_eq!(from("int?").as_deref(), Some("int"));
        assert_eq!(from("long?").as_deref(), Some("int"));
        // Both apply; `decimal` encompasses `int`, as for a plain `decimal` target.
        assert_eq!(from("decimal?").as_deref(), Some("decimal"));
        assert_eq!(from("short?"), None);
        let n = |name: &str| SourceType { name: name.into(), bases: vec![], constant: None };
        assert!(standard(&n("int"), "double?"));
        assert!(standard(&n("int?"), "double?"));
        assert!(standard(&n("N.S"), "N.S?"));
        assert!(!standard(&n("int?"), "int"));
        assert!(!standard(&n("double"), "int?"));
        assert!(!standard(&n("int?"), "object?"));
        assert!(standard(&SourceType { name: "int".into(), bases: vec![], constant: Some(5) }, "byte?"));
        assert!(!standard(&SourceType { name: "int".into(), bases: vec![], constant: Some(300) }, "byte?"));
    }

    #[test]
    fn built_in_types_declare_no_user_conversion() {
        for name in ["int", "decimal", "string", "object", "int?", "int[]"] {
            assert!(!user_type(name), "{name}");
        }
        assert!(user_type(C1));
    }
}
