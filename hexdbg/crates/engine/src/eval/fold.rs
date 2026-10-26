//! Walking an expression down to a primitive value, where one exists.
//!
//! This is what answers the larger half of M1's thousand backlog entries. `true && false`,
//! `"test" + ""`, `+10.5m`, `sizeof(int)` and `-intUnary` are all refused by Phase 1 on
//! their *shape*, and none of them needs a debuggee call — only literals, the operator
//! rules in [`super::primitive`], and for the last one a single read of a local the engine
//! could already do.
//!
//! The walk is deliberately **partial**. Anything it does not recognise is
//! [`FoldError::NotPrimitive`] and goes back to the caller untouched, which is what keeps
//! this from quietly answering something it should refuse: a user-defined `operator +` is
//! a method call, and an evaluator that fell back on the primitive meaning of `+` for a
//! struct that also converts implicitly to `int` would return a plausible wrong number
//! rather than say it cannot do calls yet. The corpus pins that refusal against Roslyn.

use csharp_expr::ast::{Expr, ExprKind, Literal, TypeRef, TypeRefKind, UnaryOp};
use csharp_expr::token::IntSuffix;

use super::primitive::{self, CsType, CsValue, Operand, PrimError};

#[derive(Debug, Clone, PartialEq)]
pub enum FoldError {
    /// C# has an answer for this expression and the answer is an error.
    Prim(PrimError),
    /// A [`Leaves`] implementation failed with something it wants said: "The name 'x' does
    /// not exist in the current context" beats a sentence about primitive operators, and
    /// it is the message the suite has recorded for the leaf on its own.
    Leaf(String),
    /// Outside the primitive subset. Not a failure — a handoff.
    NotPrimitive,
    /// A leaf ran and the program's semantics raised (`EVALUATOR.md` section 8 question 4):
    /// the whole expression's answer is that throw, not a refusal.
    Thrown(Box<crate::Thrown>),
}

impl From<PrimError> for FoldError {
    fn from(e: PrimError) -> FoldError {
        match e {
            // C# has an answer and it needs a nullable type, which this subset does not
            // have. That is a handoff rather than a failure: reporting it as an error
            // would tell the user `3 + null` is invalid, and it is not.
            PrimError::Lifted => FoldError::NotPrimitive,
            other => FoldError::Prim(other),
        }
    }
}

pub type FoldResult = Result<Operand, FoldError>;

/// How the walk gets at anything that is not a literal: an identifier, a field, an element.
///
/// The engine implements this by reading the value out of the debuggee and describing it;
/// the corpus test implements it over a table of declared locals. Neither is allowed to
/// invent a value — returning `NotPrimitive` is how a leaf says "not something this walk
/// can use", and the caller then refuses the whole expression rather than guessing.
pub trait Leaves {
    fn leaf(&mut self, expr: &Expr) -> FoldResult;
}

/// A [`Leaves`] that has none: every leaf is outside the subset, so only fully constant
/// expressions fold. This is the whole of `nc-sizeof` and most of `nc-evaluate`'s
/// operator tests.
pub struct ConstantsOnly;

impl Leaves for ConstantsOnly {
    fn leaf(&mut self, _expr: &Expr) -> FoldResult {
        Err(FoldError::NotPrimitive)
    }
}

pub fn fold(expr: &Expr, leaves: &mut dyn Leaves) -> FoldResult {
    match &expr.kind {
        ExprKind::Literal(lit) => Ok(Operand::constant(primitive::literal(lit)?)),
        ExprKind::Paren(inner) => fold(inner, leaves),

        ExprKind::Unary { op, operand } => {
            // §12.9.3: `-2147483648` is an `int`, even though the literal `2147483648` on
            // its own is a `uint` — the negation and the literal are read together. The
            // same rule gives `-9223372036854775808` its `long`. By the time the operand is
            // a value the information is gone, so it is recognised here on the shape.
            if *op == UnaryOp::Minus {
                if let ExprKind::Literal(Literal::Int { value, suffix }) = &operand.kind {
                    if *value == 1 << 31 && *suffix == IntSuffix::None {
                        return Ok(Operand::constant(CsValue::Int(i32::MIN)));
                    }
                    if *value == 1 << 63 && matches!(suffix, IntSuffix::None | IntSuffix::L) {
                        return Ok(Operand::constant(CsValue::Long(i64::MIN)));
                    }
                }
            }
            let value = fold(operand, leaves)?;
            Ok(Operand::computed(primitive::unary(*op, &value)?, value.constant))
        }

        // `x == default`: the literal takes the other operand's type (C# §12.8.21), and only
        // `==` and `!=` take one -- every other operator is CS8310 over it, `&&` and `||` give
        // it no target (CS8716), and `default == default` is CS8315. Each checked against the
        // .NET 10 compiler (2026-10-24).
        ExprKind::Binary { op, left, right } if is_default_literal(left) || is_default_literal(right) => {
            use csharp_expr::ast::BinaryOp;
            match op {
                BinaryOp::Equal | BinaryOp::NotEqual => {}
                BinaryOp::LogicalAnd | BinaryOp::LogicalOr => {
                    return Err(FoldError::Leaf("There is no target type for the default literal.".to_string()))
                }
                other => {
                    return Err(FoldError::Leaf(format!("Operator '{}' cannot be applied to operand 'default'", other.text())))
                }
            }
            if is_default_literal(left) && is_default_literal(right) {
                return Err(FoldError::Leaf(format!("Operator '{}' is ambiguous on operands 'default' and 'default'", op.text())));
            }
            let (known, written_left) = if is_default_literal(left) { (fold(right, leaves)?, false) } else { (fold(left, leaves)?, true) };
            let zero = default_operand(known.ty())?;
            let (a, b) = if written_left { (known, zero) } else { (zero, known) };
            let constant = a.constant && b.constant;
            Ok(Operand::computed(primitive::binary(*op, &a, &b)?, constant))
        }

        ExprKind::Binary { op, left, right } => {
            use csharp_expr::ast::BinaryOp;
            let a = fold(left, leaves)?;
            let short_circuits = matches!(op, BinaryOp::LogicalAnd | BinaryOp::LogicalOr)
                && a.value == CsValue::Bool(*op == BinaryOp::LogicalOr);
            let b = fold(right, leaves);

            // `&&` and `||` short-circuit the **evaluation** and nothing else. C# still
            // binds both operands, so `true || 2` is CS0019 however little the right side
            // is needed — but `false && (1 / 0 == 0)` is `false` rather than a division by
            // zero, because that failure happens at evaluation and evaluation is what was
            // skipped. Separating the two is why this is not simply an early return.
            if short_circuits {
                let right_is_bool = match &b {
                    Ok(value) => value.value.ty() == CsType::Bool,
                    // A right operand that failed at *evaluation* is taken to have been
                    // well typed, since a type error would have been reported instead.
                    // That is an approximation, and its one blind spot is an operand that
                    // is both: `true || (1 / 0)` answers true where C# reports CS0019.
                    // Kept, because the alternative is to evaluate the right operand of a
                    // short circuit, and breaking `false && (1 / 0 == 0)` to catch a
                    // pathological case is the worse trade.
                    //
                    // Anything outside the subset is unknown and hands the whole thing back.
                    Err(FoldError::Prim(error)) => error.code().is_none(),
                    Err(other) => return Err(other.clone()),
                };
                if !right_is_bool {
                    let right_ty = b.map(|v| v.value.ty()).unwrap_or(CsType::Null);
                    return Err(FoldError::Prim(PrimError::NoBinaryOperator {
                        op: op.text(),
                        left: a.value.ty(),
                        right: right_ty,
                    }));
                }
                return Ok(a);
            }

            let b = b?;
            Ok(Operand::computed(primitive::binary(*op, &a, &b)?, a.constant && b.constant))
        }

        ExprKind::Conditional { condition, when_true, when_false } => {
            let test = fold(condition, leaves)?;
            let CsValue::Bool(taken) = test.value else {
                return Err(FoldError::NotPrimitive);
            };
            // Both branches are folded even though one is discarded, because the *type* of
            // a `?:` comes from both: `true ? 1 : 2m` is a decimal, and answering with the
            // taken branch's own type would make it an int.
            //
            // A branch that reads a pattern's variable it would not have assigned is only being
            // typed, and is not taken: the other branch answers at its own type (2026-10-25,
            // `PrimError::Unassigned`; an approximation where the two types differ).
            let unassigned = |r: &FoldResult| matches!(r, Err(FoldError::Prim(PrimError::Unassigned(_))));
            let (yes, no) = (fold(when_true, leaves), fold(when_false, leaves));
            if !taken && unassigned(&yes) {
                return no;
            }
            if taken && unassigned(&no) {
                return yes;
            }
            let (yes, no) = (yes?, no?);
            let common = primitive::conditional_type(&yes, &no)?;
            let chosen = if taken { yes } else { no };
            let value = if chosen.value.ty() == common || common == CsType::Null {
                chosen.value
            } else {
                primitive::cast(common, &chosen.value)?
            };
            Ok(Operand::computed(value, test.constant && chosen.constant))
        }

        ExprKind::Coalesce { left, right } => {
            let a = fold(left, leaves)?;
            let b = fold(right, leaves)?;
            // The operands' own types, so a `string` that holds null is named `string`.
            let (lt, rt) = (a.ty(), b.ty());

            // **`??` is about the left operand's type, not about its value.** `test_int ?? x`
            // is CS0019 whatever `test_int` holds, because an `int` can never be null and
            // the operator has nothing to do. Answering it with `test_int` looks right on
            // every example where the left side happens to be non-null, which is every
            // example — and the first version of this did exactly that until difftest
            // caught it against netcoredbg. The corpus now asks every type on both sides.
            //
            // `null ?? null` is CS0019 too: the bare literal has no type on either side for
            // the operator to produce. A null that came from the debuggee *does* have one,
            // so `str_null ?? A_string` is the case the operator exists for.
            let both_untyped = is_null_literal(left) && is_null_literal(right);
            let nullable = |ty| matches!(ty, CsType::String | CsType::Null);
            if both_untyped || !nullable(lt) || !nullable(rt) {
                return Err(FoldError::Prim(PrimError::NoBinaryOperator { op: "??", left: lt, right: rt }));
            }
            Ok(if a.value == CsValue::Null { b } else { a })
        }

        ExprKind::Cast { ty, operand } => {
            let Some(target) = primitive_type(ty) else {
                return Err(FoldError::NotPrimitive);
            };
            // `(int)default`: the literal takes the cast's type (C# §12.8.21), a constant.
            if is_default_literal(operand) {
                return default_operand(target);
            }
            let value = fold(operand, leaves)?;
            Ok(Operand::computed(primitive::cast(target, &value.value)?, value.constant))
        }

        // `default(T)` of a C# primitive: its zero, a constant (§9.3); `default(string)` is a
        // null *string*. Anything else -- a `T?`, a class, a struct -- is the caller's.
        ExprKind::Default(Some(ty)) => match primitive_type(ty) {
            Some(target) => default_operand(target),
            None => Err(FoldError::NotPrimitive),
        },

        ExprKind::SizeOf(ty) => {
            let size = primitive_type(ty).and_then(CsType::size_of).ok_or(FoldError::NotPrimitive)?;
            Ok(Operand::constant(CsValue::Int(size)))
        }

        // `unchecked(x)` is what this evaluator already does everywhere, so it is
        // transparent. `checked(x)` is **not** implemented rather than silently treated as
        // unchecked: it has to throw where the unchecked form wraps, and answering
        // `checked(2147483647 + 1)` with -2147483648 would be a wrong answer dressed as a
        // right one. Refused until something asks for it.
        ExprKind::Unchecked(inner) => fold(inner, leaves),

        _ => leaves.leaf(expr),
    }
}

/// The `default` literal, with no type of its own: it takes one from where it is used.
fn is_default_literal(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Default(None) => true,
        ExprKind::Paren(inner) => is_default_literal(inner),
        _ => false,
    }
}

/// The zero of a C# primitive as a constant operand: `default(string)` is a null typed
/// `string`, which the operators and the rendering keep.
fn default_operand(target: CsType) -> FoldResult {
    match target {
        CsType::String => Ok(Operand { value: CsValue::Null, constant: true, null_of: Some(CsType::String) }),
        other => super::names::zero_of(other).map(Operand::constant).ok_or(FoldError::NotPrimitive),
    }
}

/// The bare `null` literal, which is the one expression with no type at all. A null that
/// arrived from the debuggee is a null *of something*, and the two are different operands.
fn is_null_literal(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Literal(Literal::Null) => true,
        ExprKind::Paren(inner) => is_null_literal(inner),
        _ => false,
    }
}

/// A written type that names a C# primitive. Anything with a rank, a pointer or a `?` is
/// not one: `int[]` and `int?` are different types with different operators, and reading
/// them as `int` would be worse than not reading them at all.
pub fn primitive_type(ty: &TypeRef) -> Option<CsType> {
    if ty.nullable || !ty.array_ranks.is_empty() || ty.pointer_depth > 0 {
        return None;
    }
    match &ty.kind {
        TypeRefKind::Predefined(keyword) => CsType::from_keyword(*keyword),
        TypeRefKind::Named(parts) if parts.iter().all(|p| p.type_args.is_empty()) => {
            let name = parts.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(".");
            CsType::from_framework_name(&name)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use csharp_expr::parse;

    fn constant(text: &str) -> Result<CsValue, FoldError> {
        let parsed = parse(text);
        let tree = parsed.expr.as_ref().expect(text);
        assert!(parsed.diagnostics.is_empty(), "{text} did not parse");
        fold(tree, &mut ConstantsOnly).map(|o| o.value)
    }

    #[test]
    fn the_suite_s_own_operator_expressions_fold() {
        assert_eq!(constant("1 + 1").unwrap(), CsValue::Int(2));
        assert_eq!(constant("true && false").unwrap(), CsValue::Bool(false));
        assert_eq!(constant("5 | 8").unwrap(), CsValue::Int(13));
        assert_eq!(constant("\"test\" + \"\"").unwrap(), CsValue::String("test".into()));
        assert_eq!(constant("sizeof(decimal)").unwrap(), CsValue::Int(16));
        assert_eq!(constant("-(-7)").unwrap(), CsValue::Int(7));
        assert_eq!(constant("+10.5m").unwrap().to_string_for_test(), "10.5");
    }

    /// The literal that only means what it means because of the sign in front of it.
    #[test]
    fn int_min_is_a_literal_and_its_negation_together() {
        assert_eq!(constant("-2147483648").unwrap(), CsValue::Int(i32::MIN));
        // without the sign the same digits are a uint, which is what makes the rule needed
        assert_eq!(constant("2147483648").unwrap(), CsValue::UInt(2147483648));
        assert_eq!(constant("-9223372036854775808").unwrap(), CsValue::Long(i64::MIN));
    }

    #[test]
    fn a_short_circuit_is_semantics_and_not_an_optimisation() {
        assert_eq!(constant("false && (1 / 0 == 0)").unwrap(), CsValue::Bool(false));
        assert_eq!(constant("true || (1 / 0 == 0)").unwrap(), CsValue::Bool(true));
        // and the same expression without the guard does divide by zero
        assert_eq!(constant("1 / 0"), Err(FoldError::Prim(PrimError::DivideByZero)));
    }

    /// The bug difftest caught that the corpus had not: `??` over a left operand that can
    /// never be null. Every example passes if you answer with the left side, because the
    /// left side is never null — which is the whole reason it is an error.
    #[test]
    fn coalesce_needs_a_left_operand_that_could_have_been_null() {
        assert!(matches!(constant("1 ?? 2"), Err(FoldError::Prim(_))));
        assert!(matches!(constant("1m ?? 2m"), Err(FoldError::Prim(_))));
        assert!(matches!(constant("null ?? null"), Err(FoldError::Prim(_))));
        assert!(matches!(constant("\"s\" ?? 2"), Err(FoldError::Prim(_))));
        // and the shapes that do work
        assert_eq!(constant("\"s\" ?? \"t\"").unwrap(), CsValue::String("s".into()));
        assert_eq!(constant("null ?? \"t\"").unwrap(), CsValue::String("t".into()));
    }

    #[test]
    fn a_conditional_takes_its_type_from_both_branches() {
        assert_eq!(constant("true ? 1 : 2").unwrap(), CsValue::Int(1));
        assert_eq!(constant("true ? 1 : 2m").unwrap().ty(), CsType::Decimal);
        assert_eq!(constant("false ? 1 : 2L").unwrap(), CsValue::Long(2));
    }

    /// Everything outside the subset hands back rather than guessing, which is what lets
    /// the caller keep Phase 1's refusal message for it.
    #[test]
    fn anything_that_is_not_a_primitive_expression_hands_back() {
        for text in ["a + 1", "a.b", "f()", "a[0]", "new int[1]", "typeof(int)", "checked(1 + 1)"] {
            assert_eq!(constant(text), Err(FoldError::NotPrimitive), "{text}");
        }
    }
}

#[cfg(test)]
impl CsValue {
    fn to_string_for_test(&self) -> String {
        match self {
            CsValue::Decimal(d) => d.to_string(),
            other => format!("{other:?}"),
        }
    }
}
