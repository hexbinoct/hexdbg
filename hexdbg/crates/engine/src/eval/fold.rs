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

    /// An operator the fold handed back, met as the **operand of another operator**: `s >
    /// spots[0]` inside `s > spots[0] && s.X > 3`, where `>` is the one `Spot` declares
    /// (2026-10-26). The fold cannot bind a user-defined operator, and before this the whole
    /// expression went back with it -- and no caller binds `&&`, `||`, `!` or `?:` over what
    /// such an operator answers. A resolver that can bind one (C# §12.4.4, the binder's
    /// `user_operator`) answers it here as the primitive it returns; anything else, and every
    /// resolver that cannot, hands back as before. The root of an expression is never offered
    /// here: its caller binds it after the fold, as it always has.
    fn operator(&mut self, _expr: &Expr) -> FoldResult {
        Err(FoldError::NotPrimitive)
    }

    /// An operand of `expr`'s static type, from declarations alone -- nothing evaluated -- for
    /// an operand C# does not evaluate that could not be read without a call ([`skipped`]):
    /// the fold needs only its type. `None` where declarations do not say.
    fn static_operand(&mut self, _expr: &Expr) -> Option<Operand> {
        None
    }
}

/// An operand C# does **not evaluate** (2026-11-02): the right of a `&&`/`||` that
/// short-circuits, the `?:` branch not taken, the right of a `??` whose left has a value. The
/// fold still reads it, for its type -- `true ? 1 : 2m` is a decimal -- but with no call made
/// in the program ([`crate::funceval::not_evaluated`]); where it then fails because a call
/// was wanted, its type comes from declarations ([`Leaves::static_operand`]) and it answers a
/// placeholder of that type, which is never the answer. Anything else fails as before.
fn skipped(expr: &Expr, leaves: &mut dyn Leaves, read: fn(&Expr, &mut dyn Leaves) -> FoldResult) -> FoldResult {
    match crate::funceval::not_evaluated(|| read(expr, leaves)) {
        Err(FoldError::Leaf(why)) => leaves.static_operand(expr).ok_or(FoldError::Leaf(why)),
        other => other,
    }
}

/// An operand of an operator, folded; where it is itself an operator the fold hands back,
/// offered to [`Leaves::operator`].
fn operand(expr: &Expr, leaves: &mut dyn Leaves) -> FoldResult {
    match fold(expr, leaves) {
        Err(FoldError::NotPrimitive) if is_operator_node(expr) => leaves.operator(expr),
        other => other,
    }
}

/// A unary or binary operator, parenthesised or not.
fn is_operator_node(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Paren(inner) => is_operator_node(inner),
        ExprKind::Unary { .. } | ExprKind::Binary { .. } => true,
        _ => false,
    }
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
            let value = self::operand(operand, leaves)?;
            if value.lifted {
                return lifted_unary(*op, &value);
            }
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
            // Against a `T?` the literal is a `T?`'s default: no value (`someInt == default`).
            let zero = if known.lifted { Operand::nullable(None, known.ty()) } else { default_operand(known.ty())? };
            let (a, b) = if written_left { (known, zero) } else { (zero, known) };
            if a.lifted || b.lifted {
                return lifted_binary(*op, &a, &b);
            }
            let constant = a.constant && b.constant;
            Ok(Operand::computed(primitive::binary(*op, &a, &b)?, constant))
        }

        ExprKind::Binary { op, left, right } => {
            use csharp_expr::ast::BinaryOp;
            let a = operand(left, leaves)?;
            let short_circuits = matches!(op, BinaryOp::LogicalAnd | BinaryOp::LogicalOr)
                && a.value == CsValue::Bool(*op == BinaryOp::LogicalOr);
            let b = if short_circuits { skipped(right, leaves, operand) } else { operand(right, leaves) };
            // `&&` and `||` are not lifted (§12.4.8 lists neither): over a `bool?` they are
            // CS0019, whichever side it is on and however little the right side is needed.
            if matches!(op, BinaryOp::LogicalAnd | BinaryOp::LogicalOr) && (a.lifted || matches!(&b, Ok(r) if r.lifted)) {
                let right = b.as_ref().map(|r| r.type_name()).unwrap_or_else(|_| "?".into());
                return Err(no_operator(op.text(), &a.type_name(), &right));
            }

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
                    // A leaf that threw (`m.Value.CompareTo(5)` with no value, `p.Home.City`
                    // through a null Home) failed at evaluation too, and was skipped: the
                    // guard is what it guards against (2026-10-31; the throw was the answer).
                    Err(FoldError::Thrown(_)) => true,
                    Err(other) => return Err(other.clone()),
                };
                if !right_is_bool {
                    // The operand's type, so a `string` that holds null is named `string`.
                    let right_ty = b.map(|v| v.ty()).unwrap_or(CsType::Null);
                    return Err(FoldError::Prim(PrimError::NoBinaryOperator {
                        op: op.text(),
                        left: a.value.ty(),
                        right: right_ty,
                    }));
                }
                return Ok(a);
            }

            let b = b?;
            if a.lifted || b.lifted {
                return lifted_binary(*op, &a, &b);
            }
            Ok(Operand::computed(primitive::binary(*op, &a, &b)?, a.constant && b.constant))
        }

        ExprKind::Conditional { condition, when_true, when_false } => {
            let test = operand(condition, leaves)?;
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
            //
            // A branch that failed at evaluation -- a throw (`m.Value` with no value, a read
            // through a null) or a runtime error with no compiler code -- is not taken either,
            // and is skipped as C# skips it (2026-10-31; `m.HasValue ? m.Value : 0` threw for a
            // null `m`), by the same approximation where the two types differ.
            let unassigned = |r: &FoldResult| match r {
                Err(FoldError::Prim(PrimError::Unassigned(_)) | FoldError::Thrown(_)) => true,
                Err(FoldError::Prim(PrimError::Lifted)) => false,
                Err(FoldError::Prim(e)) => e.code().is_none(),
                _ => false,
            };
            let (yes, no) = if taken { (fold(when_true, leaves), skipped(when_false, leaves, fold)) } else { (skipped(when_true, leaves, fold), fold(when_false, leaves)) };
            if !taken && unassigned(&yes) {
                return no;
            }
            if taken && unassigned(&no) {
                return yes;
            }
            let (yes, no) = (yes?, no?);
            if yes.lifted || no.lifted {
                return lifted_conditional(if taken { &yes } else { &no }, &yes, &no);
            }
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
            // `b` is evaluated only when `a` is null (§12.15).
            let b = if a.is_null() { fold(right, leaves)? } else { skipped(right, leaves, fold)? };
            if a.lifted || b.lifted {
                return lifted_coalesce(&a, &b);
            }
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

        // `(int?)x`: a nullable conversion to `T?` (§10.6.1), the value converted to `T`, or
        // none; `(int?)null` is a `T?` with none.
        ExprKind::Cast { ty, operand } if nullable_primitive_type(ty).is_some() => {
            let target = nullable_primitive_type(ty).expect("checked just above");
            if is_default_literal(operand) {
                return Ok(Operand::nullable(None, target));
            }
            let value = fold(operand, leaves)?;
            // The conversion is the compiler's question, asked of the types before any value:
            // `(bool?)noneInt` is CS0030 though there is nothing to convert, and the sentence
            // names both sides as written (`'int?' to 'bool?'`), checked against the .NET 10
            // compiler (2026-10-26).
            let from = value.ty();
            let untyped_null = is_untyped_null(&value);
            if !untyped_null && (from == CsType::String || from == CsType::Null || (from == CsType::Bool) != (target == CsType::Bool)) {
                return Err(FoldError::Leaf(format!("Cannot convert type '{}' to '{}?'", value.type_name(), target.name())));
            }
            if value.is_null() {
                return Ok(Operand::nullable(None, target));
            }
            Ok(Operand::nullable(Some(primitive::cast(target, &value.value)?), target))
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
            // `(int)someInt`: the explicit nullable conversion (§10.3.4), which unwraps --
            // and throws where there is nothing to unwrap, as `Nullable<T>.Value` does.
            if value.lifted {
                // Whether the conversion exists is the compiler's question, asked before any
                // value: `(bool)noneInt` is CS0030, not the no-value throw (2026-11-02, the
                // compiler sweep), as `(bool?)noneInt` already was above.
                if target == CsType::String || (value.ty() == CsType::Bool) != (target == CsType::Bool) {
                    return Err(FoldError::Leaf(format!("Cannot convert type '{}' to '{}'", value.type_name(), target.name())));
                }
                if value.is_null() {
                    return Err(FoldError::Prim(PrimError::NoValue));
                }
                return Ok(Operand::computed(primitive::cast(target, &value.value)?, false));
            }
            // `(string)null` is a null *string* (2026-10-31; it read `object`, the untyped
            // literal's rendering): concatenation applies to it, and its type is `string`.
            if target == CsType::String && value.is_null() {
                return Ok(Operand { value: CsValue::Null, constant: value.constant, null_of: Some(CsType::String), lifted: false });
            }
            Ok(Operand::computed(primitive::cast(target, &value.value)?, value.constant))
        }

        // `default(T)` of a C# primitive: its zero, a constant (§9.3); `default(string)` is a
        // null *string*. Anything else -- a `T?`, a class, a struct -- is the caller's.
        ExprKind::Default(Some(ty)) => match (primitive_type(ty), nullable_primitive_type(ty)) {
            (Some(target), _) => default_operand(target),
            // `default(int?)`: no value.
            (None, Some(target)) => Ok(Operand::nullable(None, target)),
            (None, None) => Err(FoldError::NotPrimitive),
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
        CsType::String => Ok(Operand { value: CsValue::Null, constant: true, null_of: Some(CsType::String), lifted: false }),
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

/// `T?` for a C# primitive `T` that is a value type: `int?`, `System.Int32?`. `None` for
/// anything else, `string?` included (a nullable *reference* annotation, not a type).
pub fn nullable_primitive_type(ty: &TypeRef) -> Option<CsType> {
    if !ty.nullable {
        return None;
    }
    let inner = TypeRef { nullable: false, ..ty.clone() };
    primitive_type(&inner).filter(|t| *t != CsType::String && *t != CsType::Null)
}

// =========================================================================================
// Lifted operators (C# §12.4.8)
// =========================================================================================
//
// Built 2026-10-26. A `T?` operand -- a `Nullable<T>` the program holds, a lambda's `int?`
// parameter, or what one of these computed -- takes the lifted form of the predefined
// operator over `T`: the operator is the one `T` has (so its result type and every CS0019
// are `T`'s, named with `?`), and
//   * `+ - * / % & | ^ << >>` and unary `+ - ~ !` answer no value when an operand has none,
//     else the operator over the values, as a `T?`; `&` and `|` over `bool?` are the
//     three-valued ones (§12.13.5): `false & null` is false, `true | null` true;
//   * `==` and `!=` answer a `bool`: two with no value are equal, one is unequal to anything
//     else, two values compare as `T`;
//   * `< > <= >=` answer a `bool`, false when either has no value;
//   * `&&` and `||` are not lifted: CS0019.
// The `null` literal beside a `T?` is a `T?` with no value. A non-nullable operand beside
// only the `null` literal (`3 + null`) is not routed here: it hands back as before.

fn no_operator(op: &str, left: &str, right: &str) -> FoldError {
    FoldError::Leaf(format!("Operator '{op}' cannot be applied to operands of type '{left}' and '{right}'"))
}

/// The `null` literal, as an operand: null, and of no type.
fn is_untyped_null(o: &Operand) -> bool {
    o.is_null() && !o.lifted && o.null_of.is_none()
}

fn lifted_unary(op: UnaryOp, value: &Operand) -> FoldResult {
    let ty = match primitive::unary_type(op, value.ty(), None) {
        Ok(ty) => ty,
        Err(PrimError::NoUnaryOperator { .. }) => {
            return Err(FoldError::Leaf(format!("Operator '{}' cannot be applied to operand of type '{}'", op.text(), value.type_name())))
        }
        Err(e) => return Err(e.into()),
    };
    if value.is_null() {
        return Ok(Operand::nullable(None, ty));
    }
    Ok(Operand::nullable(Some(primitive::unary(op, &value.unlifted())?), ty))
}

fn lifted_binary(op: csharp_expr::ast::BinaryOp, a: &Operand, b: &Operand) -> FoldResult {
    use csharp_expr::ast::BinaryOp;
    // A string beside a `T?` is concatenation (or a reference comparison), not a lifted
    // operator, and is handed back as it was.
    if a.ty() == CsType::String || b.ty() == CsType::String {
        return Err(FoldError::NotPrimitive);
    }
    let refused = || no_operator(op.text(), &a.type_name(), &b.type_name());
    if matches!(op, BinaryOp::LogicalAnd | BinaryOp::LogicalOr) {
        return Err(refused());
    }
    // The operator `T` has. The null literal takes the other operand's `T`.
    let ua = if is_untyped_null(a) { b.ty() } else { a.ty() };
    let ub = if is_untyped_null(b) { a.ty() } else { b.ty() };
    let ty = match primitive::binary_type(op, ua, None, ub, None) {
        Ok(ty) => ty,
        Err(PrimError::NoBinaryOperator { .. }) => return Err(refused()),
        // CS0034, named at the operands' lifted types, as the compiler names them.
        Err(PrimError::Ambiguous { .. }) => {
            return Err(FoldError::Leaf(format!("Operator '{}' is ambiguous on operands of type '{}' and '{}'", op.text(), a.type_name(), b.type_name())))
        }
        Err(e) => return Err(e.into()),
    };
    let (an, bn) = (a.is_null(), b.is_null());
    let values = || primitive::binary(op, &a.unlifted(), &b.unlifted());
    Ok(match op {
        BinaryOp::Equal | BinaryOp::NotEqual if an || bn => {
            let equal = an && bn;
            Operand::computed(CsValue::Bool(equal == (op == BinaryOp::Equal)), false)
        }
        BinaryOp::Less | BinaryOp::Greater | BinaryOp::LessOrEqual | BinaryOp::GreaterOrEqual if an || bn => {
            Operand::computed(CsValue::Bool(false), false)
        }
        BinaryOp::Equal
        | BinaryOp::NotEqual
        | BinaryOp::Less
        | BinaryOp::Greater
        | BinaryOp::LessOrEqual
        | BinaryOp::GreaterOrEqual => Operand::computed(values()?, false),
        BinaryOp::And | BinaryOp::Or if ty == CsType::Bool => {
            let side = |o: &Operand| match o.value {
                CsValue::Bool(v) => Some(v),
                _ => None,
            };
            let (x, y) = (side(a), side(b));
            // `false` decides `&`, `true` decides `|`, whatever the other side holds.
            let decides = op == BinaryOp::Or;
            if x == Some(decides) || y == Some(decides) {
                Operand::nullable(Some(CsValue::Bool(decides)), CsType::Bool)
            } else if x.is_none() || y.is_none() {
                Operand::nullable(None, CsType::Bool)
            } else {
                Operand::nullable(Some(values()?), CsType::Bool)
            }
        }
        _ if an || bn => Operand::nullable(None, ty),
        _ => Operand::nullable(Some(values()?), ty),
    })
}

/// `c ? x : y` with a `T?` branch (§12.18): the type is the branch the other converts to
/// implicitly -- `U` to `T?` when `U` converts to `T`, the `null` literal to any `T?`,
/// between `T?` and `U?` as between `T` and `U`; a `T?` never converts to a `U` -- else
/// CS0173.
fn lifted_conditional(chosen: &Operand, yes: &Operand, no: &Operand) -> FoldResult {
    let converts = |from: &Operand, to: &Operand| -> bool {
        if !to.lifted {
            return false;
        }
        if is_untyped_null(from) {
            return true;
        }
        from.ty() == to.ty() || primitive::implicit_numeric_conversion(from.ty(), to.ty())
    };
    let target = if converts(no, yes) {
        yes.ty()
    } else if converts(yes, no) {
        no.ty()
    } else {
        return Err(FoldError::Leaf(format!(
            "Type of conditional expression cannot be determined because there is no implicit conversion between '{}' and '{}'",
            yes.type_name(),
            no.type_name()
        )));
    };
    if chosen.is_null() {
        return Ok(Operand::nullable(None, target));
    }
    Ok(Operand::nullable(Some(primitive::cast(target, &chosen.value)?), target))
}

/// `a ?? b` with a `T?` operand (§12.15): with `A0` the `T` of a `T?` `a`, the result is
/// `A0` when `b` converts to it, else `A` when `b` converts to that, else `B` when `A0`
/// converts to it; else CS0019. `b` is the answer only when `a` has no value.
fn lifted_coalesce(a: &Operand, b: &Operand) -> FoldResult {
    let refused = || no_operator("??", &a.type_name(), &b.type_name());
    // A `T` on the left can never be null: the operator has nothing to do (CS0019).
    if !a.lifted || b.ty() == CsType::String {
        return Err(refused());
    }
    let converts = |from: CsType, to: CsType| from == to || primitive::implicit_numeric_conversion(from, to);
    let chosen = if a.is_null() { b } else { a };
    // `A0`: the answer is a `T`, never null.
    if !b.lifted && !is_untyped_null(b) && converts(b.ty(), a.ty()) {
        return Ok(Operand::computed(primitive::cast(a.ty(), &chosen.value)?, false));
    }
    let lifted_to = |target: CsType| -> FoldResult {
        if chosen.is_null() {
            return Ok(Operand::nullable(None, target));
        }
        Ok(Operand::nullable(Some(primitive::cast(target, &chosen.value)?), target))
    };
    // `A`: a `T?` (the `null` literal, or a `U?` whose `U` converts to `T`).
    if is_untyped_null(b) || (b.lifted && converts(b.ty(), a.ty())) {
        return lifted_to(a.ty());
    }
    // `B`: `A0` converts to it.
    if converts(a.ty(), b.ty()) {
        if b.lifted {
            return lifted_to(b.ty());
        }
        return Ok(Operand::computed(primitive::cast(b.ty(), &chosen.value)?, false));
    }
    Err(refused())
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

    /// `t`, `f`, `n`: the `bool?`s true, false and none; `i`, `none`: the `int?`s 7 and none.
    struct Nullables;

    impl Leaves for Nullables {
        fn leaf(&mut self, expr: &Expr) -> FoldResult {
            let ExprKind::Ident { name, .. } = &expr.kind else { return Err(FoldError::NotPrimitive) };
            Ok(match name.as_str() {
                "t" => Operand::nullable(Some(CsValue::Bool(true)), CsType::Bool),
                "f" => Operand::nullable(Some(CsValue::Bool(false)), CsType::Bool),
                "n" => Operand::nullable(None, CsType::Bool),
                "i" => Operand::nullable(Some(CsValue::Int(7)), CsType::Int),
                "none" => Operand::nullable(None, CsType::Int),
                _ => return Err(FoldError::NotPrimitive),
            })
        }
    }

    /// Lifted operators (§12.4.8), each answer checked on the .NET 10 runtime (2026-10-26):
    /// as `(value, type)`, `None` for a `T?` with no value.
    fn lifted(text: &str) -> Result<(Option<CsValue>, String), FoldError> {
        let parsed = parse(text);
        let tree = parsed.expr.as_ref().expect(text);
        fold(tree, &mut Nullables).map(|o| ((!o.is_null()).then(|| o.value.clone()), o.type_name()))
    }

    /// A lifted operator is applicable only where its unlifted one is (section 12.4.8), and an
    /// ambiguity stays CS0034 -- both found by compiling every pair of 16 constants under 12
    /// operators with the .NET 10 SDK (2026-11-02). `&`, `|` and `^` have no floating overload,
    /// so `((int?)null) & 1.5f` is CS0019 -- it answered a `float?` null, the operand with no
    /// value never reaching the check its value would have -- and `((int?)null) + 9UL` is
    /// ambiguous, as `-7 + 9UL` is, not inapplicable.
    #[test]
    fn a_lifted_operator_exists_only_where_its_unlifted_one_does() {
        let refused = |text: &str| match constant(text) {
            Err(FoldError::Leaf(m)) => m,
            Err(FoldError::Prim(e)) => e.message(),
            other => panic!("{text} answered {other:?}"),
        };
        assert_eq!(refused("((int?)null) & 1.5f"), "Operator '&' cannot be applied to operands of type 'int?' and 'float'");
        assert_eq!(refused("((int?)7) & 1.5f"), "Operator '&' cannot be applied to operands of type 'int?' and 'float'");
        assert_eq!(refused("((double?)null) & 1"), "Operator '&' cannot be applied to operands of type 'double?' and 'int'");
        assert_eq!(refused("((decimal?)null) | 1m"), "Operator '|' cannot be applied to operands of type 'decimal?' and 'decimal'");
        assert_eq!(refused("-7 & 1.5f"), "Operator '&' cannot be applied to operands of type 'int' and 'float'");
        assert_eq!(refused("((int?)null) + 9UL"), "Operator '+' is ambiguous on operands of type 'int?' and 'ulong'");
        assert_eq!(refused("((long?)7) + 9UL"), "Operator '+' is ambiguous on operands of type 'long?' and 'ulong'");
        assert!(matches!(constant("((int?)7) & 3"), Ok(CsValue::Int(3))));
        // A shift's count is an `int`, lifted or not (the sweep's `locals` set, `vni << vu`).
        assert_eq!(refused("((int?)null) << 7u"), "Operator '<<' cannot be applied to operands of type 'int?' and 'uint'");
        // A conversion that does not exist is CS0030 before there is a value to lack.
        assert_eq!(refused("(bool)((int?)null)"), "Cannot convert type 'int?' to 'bool'");
        assert_eq!(refused("(int)((bool?)null)"), "Cannot convert type 'bool?' to 'int'");
    }

    /// `?:` over two primitive branches is typed as Roslyn types it (section 12.18), each row
    /// compiled with the .NET 10 SDK (2026-11-02): the branch type both convert to, a constant
    /// taking its constant conversion, the better of two; CS0173 where neither. Until then the
    /// branches were promoted as a binary operator's operands (`int` for the first four).
    #[test]
    fn a_conditional_takes_the_branch_type_both_convert_to() {
        let typed = [
            ("true ? (byte)1 : (short)2", CsType::Short),
            ("true ? (sbyte)1 : (short)2", CsType::Short),
            ("true ? (byte)1 : (ushort)4", CsType::UShort),
            ("true ? 'a' : (ushort)4", CsType::UShort),
            ("true ? 5 : 6u", CsType::UInt),
            ("true ? 2 : (byte)1", CsType::Int),
            ("true ? (byte)1 : 2", CsType::Int),
            ("true ? 8UL : 1", CsType::ULong),
            ("true ? 6u : 7L", CsType::Long),
            ("true ? 1 : 2.5", CsType::Double),
            ("false ? 1 : 'b'", CsType::Int),
        ];
        for (text, ty) in typed {
            assert_eq!(constant(text).map(|v| v.ty()), Ok(ty), "{text}");
        }
        for text in ["true ? (sbyte)1 : (ushort)2", "true ? (sbyte)1 : (byte)2", "true ? -1 : 6u", "true ? 1.5f : 2m", "true ? true : 1"] {
            assert!(matches!(constant(text), Err(FoldError::Prim(e)) if e.code() == Some("CS0173")), "{text}");
        }
    }

    #[test]
    fn bool_nullable_and_and_or_are_three_valued() {
        let b = |v: Option<bool>| (v.map(CsValue::Bool), "bool?".to_string());
        assert_eq!(lifted("f & n").unwrap(), b(Some(false)));
        assert_eq!(lifted("n & f").unwrap(), b(Some(false)));
        assert_eq!(lifted("t & n").unwrap(), b(None));
        assert_eq!(lifted("t | n").unwrap(), b(Some(true)));
        assert_eq!(lifted("f | n").unwrap(), b(None));
        assert_eq!(lifted("t ^ n").unwrap(), b(None));
        assert_eq!(lifted("t & f").unwrap(), b(Some(false)));
        assert_eq!(lifted("!n").unwrap(), b(None));
        assert_eq!(lifted("!t").unwrap(), b(Some(false)));
        assert_eq!(lifted("n == null").unwrap(), (Some(CsValue::Bool(true)), "bool".into()));
        assert_eq!(lifted("t == true").unwrap(), (Some(CsValue::Bool(true)), "bool".into()));
        assert!(matches!(lifted("t && f"), Err(FoldError::Leaf(m)) if m == "Operator '&&' cannot be applied to operands of type 'bool?' and 'bool?'"));
    }

    #[test]
    fn a_nullable_conversion_and_the_untyped_null() {
        assert_eq!(lifted("i + null").unwrap(), (None, "int?".into()));
        assert_eq!(lifted("none ?? i").unwrap(), (Some(CsValue::Int(7)), "int?".into()));
        assert_eq!(lifted("i << 1").unwrap(), (Some(CsValue::Int(14)), "int?".into()));
        assert_eq!(lifted("(long)i").unwrap(), (Some(CsValue::Long(7)), "long".into()));
        assert_eq!(lifted("(long)none"), Err(FoldError::Prim(PrimError::NoValue)));
        assert!(matches!(lifted("i + t"), Err(FoldError::Leaf(m)) if m == "Operator '+' cannot be applied to operands of type 'int?' and 'bool?'"));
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
