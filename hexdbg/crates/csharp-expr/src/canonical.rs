//! A canonical rendering of an expression, for comparing our parse against Roslyn's.
//!
//! The two trees cannot be compared node for node: Roslyn models `a?.b.c` as a
//! `ConditionalAccessExpression` wrapping a member access over a *binding*, and we model
//! it as a member access carrying a flag. Both readings are right and neither is the
//! other's shape. So each side renders to the same small s-expression language instead,
//! and the differential test compares the two strings
//! (`tools/roslyn-oracle` produces Roslyn's side).
//!
//! Two rules keep the comparison honest rather than merely equal:
//!
//! * **Literals and types render as their source text**, sliced from the original by span.
//!   A literal's *value* is a place the two could differ for uninteresting reasons — escape
//!   handling, float formatting, how `10.5m` is stored — and the source text is exactly
//!   comparable. Types go further and drop whitespace, so `List<int>` and `List< int >`
//!   render alike; the parser's job there is to find the type's extent, not to re-model
//!   C#'s type syntax twice.
//! * **Nothing is elided.** Every node contributes, so a dropped subtree cannot pass.
//!
//! The one deliberate weakening is interpolated strings: a text run renders as its length
//! rather than its content, because our AST stores decoded text and Roslyn stores source.
//! The holes, which are expressions and the part a parser can get wrong, are compared in
//! full.

use crate::ast::*;
use crate::span::Span;

/// Render `expr` in the canonical language. `text` is the expression it was parsed from.
pub fn canonical(expr: &Expr, text: &str) -> String {
    let mut out = String::new();
    write_expr(&mut out, expr, text);
    out
}

fn source(span: Span, text: &str) -> String {
    span.slice(text).unwrap_or("?").to_string()
}

/// Source text with every whitespace character removed: for types, where spacing is not
/// meaningful and re-modelling C#'s type grammar on both sides would be the bigger risk.
fn compact(span: Span, text: &str) -> String {
    span.slice(text).unwrap_or("?").split_whitespace().collect()
}

fn write_type(out: &mut String, ty: &TypeRef, text: &str) {
    out.push_str(&compact(ty.span, text));
}

fn write_expr(out: &mut String, expr: &Expr, text: &str) {
    match &expr.kind {
        // Literals carry their source text, not their value.
        ExprKind::Literal(_) => out.push_str(&source(expr.span, text)),

        ExprKind::Ident { name, type_args } => {
            out.push_str(name);
            write_type_args(out, type_args, text);
        }
        ExprKind::PseudoVar(name) => out.push_str(name),
        ExprKind::This => out.push_str("this"),
        ExprKind::Base => out.push_str("base"),
        ExprKind::PredefinedType(kw) => out.push_str(kw.text()),

        ExprKind::Member { receiver, name, type_args, null_conditional } => {
            out.push_str(if *null_conditional { "(?. " } else { "(. " });
            write_expr(out, receiver, text);
            out.push(' ');
            out.push_str(name);
            write_type_args(out, type_args, text);
            out.push(')');
        }
        ExprKind::Invoke { callee, args } => {
            out.push_str("(call ");
            write_expr(out, callee, text);
            for arg in args {
                out.push(' ');
                if let Some(name) = &arg.name {
                    out.push_str(name);
                    out.push(':');
                }
                if let Some(modifier) = arg.modifier {
                    out.push_str(match modifier {
                        ArgModifier::Ref => "ref ",
                        ArgModifier::Out => "out ",
                        ArgModifier::In => "in ",
                    });
                }
                write_expr(out, &arg.value, text);
            }
            out.push(')');
        }
        ExprKind::Index { receiver, args, null_conditional } => {
            out.push_str(if *null_conditional { "(?[] " } else { "([] " });
            write_expr(out, receiver, text);
            for arg in args {
                out.push(' ');
                write_expr(out, arg, text);
            }
            out.push(')');
        }

        ExprKind::Unary { op, operand } => {
            let name = match op {
                UnaryOp::Plus => "u+",
                UnaryOp::Minus => "u-",
                UnaryOp::Not => "!",
                UnaryOp::Complement => "~",
                UnaryOp::PreIncrement => "pre++",
                UnaryOp::PreDecrement => "pre--",
                UnaryOp::PostIncrement => "post++",
                UnaryOp::PostDecrement => "post--",
            };
            out.push('(');
            out.push_str(name);
            out.push(' ');
            write_expr(out, operand, text);
            out.push(')');
        }
        ExprKind::Binary { op, left, right } => {
            out.push('(');
            out.push_str(op.text());
            out.push(' ');
            write_expr(out, left, text);
            out.push(' ');
            write_expr(out, right, text);
            out.push(')');
        }
        ExprKind::Coalesce { left, right } => {
            out.push_str("(?? ");
            write_expr(out, left, text);
            out.push(' ');
            write_expr(out, right, text);
            out.push(')');
        }
        ExprKind::Conditional { condition, when_true, when_false } => {
            out.push_str("(?: ");
            write_expr(out, condition, text);
            out.push(' ');
            write_expr(out, when_true, text);
            out.push(' ');
            write_expr(out, when_false, text);
            out.push(')');
        }

        ExprKind::Cast { ty, operand } => {
            out.push_str("(cast ");
            write_type(out, ty, text);
            out.push(' ');
            write_expr(out, operand, text);
            out.push(')');
        }
        ExprKind::As { operand, ty } => {
            out.push_str("(as ");
            write_expr(out, operand, text);
            out.push(' ');
            write_type(out, ty, text);
            out.push(')');
        }
        ExprKind::Is { operand, ty } => {
            out.push_str("(is ");
            write_expr(out, operand, text);
            out.push(' ');
            write_type(out, ty, text);
            out.push(')');
        }
        ExprKind::IsPattern { operand, pattern } => {
            out.push_str("(is ");
            write_expr(out, operand, text);
            out.push(' ');
            write_pattern(out, pattern, text);
            out.push(')');
        }
        ExprKind::Switch { governing, arms } => {
            out.push_str("(switch ");
            write_expr(out, governing, text);
            for arm in arms {
                out.push_str(" (arm ");
                write_pattern(out, &arm.pattern, text);
                if let Some(guard) = &arm.guard {
                    out.push_str(" when:");
                    write_expr(out, guard, text);
                }
                out.push(' ');
                write_expr(out, &arm.value, text);
                out.push(')');
            }
            out.push(')');
        }

        ExprKind::New { ty, args, initializer, array_sizes } => {
            out.push_str("(new ");
            match ty {
                Some(ty) => write_type(out, ty, text),
                None => out.push_str("[]"),
            }
            for size in array_sizes {
                out.push_str(" size:");
                write_expr(out, size, text);
            }
            for arg in args {
                out.push(' ');
                write_expr(out, &arg.value, text);
            }
            for item in initializer {
                out.push_str(" init:");
                write_expr(out, item, text);
            }
            out.push(')');
        }
        ExprKind::TypeOf(ty) => {
            out.push_str("(typeof ");
            write_type(out, ty, text);
            out.push(')');
        }
        ExprKind::SizeOf(ty) => {
            out.push_str("(sizeof ");
            write_type(out, ty, text);
            out.push(')');
        }
        ExprKind::NameOf(inner) => {
            out.push_str("(nameof ");
            write_expr(out, inner, text);
            out.push(')');
        }
        // A bare `default` is a literal to Roslyn and renders as its own text; `default(T)`
        // is an expression and renders as a form. Following that split keeps the two sides
        // comparable without either pretending the other's shape.
        ExprKind::Default(None) => out.push_str("default"),
        ExprKind::Default(Some(ty)) => {
            out.push_str("(default ");
            write_type(out, ty, text);
            out.push(')');
        }
        ExprKind::Checked(inner) => {
            out.push_str("(checked ");
            write_expr(out, inner, text);
            out.push(')');
        }
        ExprKind::Unchecked(inner) => {
            out.push_str("(unchecked ");
            write_expr(out, inner, text);
            out.push(')');
        }

        ExprKind::Lambda { parameters, body } => {
            out.push_str("(lambda (");
            for (i, parameter) in parameters.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                out.push_str(&parameter.name);
            }
            out.push_str(") ");
            write_expr(out, body, text);
            out.push(')');
        }
        ExprKind::Tuple(elements) => {
            out.push_str("(tuple");
            for element in elements {
                out.push(' ');
                if let Some(name) = &element.name {
                    out.push_str(name);
                    out.push(':');
                }
                write_expr(out, &element.value, text);
            }
            out.push(')');
        }
        ExprKind::Interpolation(parts) => {
            out.push_str("(interp");
            for part in parts {
                out.push(' ');
                match part {
                    // by length, not content: we hold decoded text and Roslyn holds source
                    InterpolationPart::Text(t) => out.push_str(&format!("text:{}", t.chars().count())),
                    InterpolationPart::Hole { expr, alignment, format } => {
                        out.push_str("(hole ");
                        write_expr(out, expr, text);
                        if let Some(alignment) = alignment {
                            out.push_str(" align:");
                            write_expr(out, alignment, text);
                        }
                        if let Some(format) = format {
                            out.push_str(" format:");
                            out.push_str(format);
                        }
                        out.push(')');
                    }
                }
            }
            out.push(')');
        }

        ExprKind::Assign { target, op, value } => {
            out.push('(');
            out.push_str(op.map(|o| o.text()).unwrap_or(""));
            out.push_str("= ");
            write_expr(out, target, text);
            out.push(' ');
            write_expr(out, value, text);
            out.push(')');
        }
        ExprKind::Paren(inner) => {
            out.push_str("(paren ");
            write_expr(out, inner, text);
            out.push(')');
        }
    }
}

/// A pattern, as `tools/roslyn-oracle/Canonical.cs` renders Roslyn's: a constant as its
/// expression, a type as its compact text, every other kind as a form named for it.
fn write_pattern(out: &mut String, pattern: &Pattern, text: &str) {
    let form = |out: &mut String, name: &str, inner: &[&Pattern]| {
        out.push('(');
        out.push_str(name);
        for p in inner {
            out.push(' ');
            write_pattern(out, p, text);
        }
        out.push(')');
    };
    match &pattern.kind {
        PatternKind::Constant(value) => write_expr(out, value, text),
        PatternKind::Type(ty) => write_type(out, ty, text),
        PatternKind::Declaration { ty, designation } => {
            out.push_str("(decl ");
            write_type(out, ty, text);
            out.push(' ');
            write_designation(out, designation);
            out.push(')');
        }
        PatternKind::Var(designation) => {
            out.push_str("(var ");
            write_designation(out, designation);
            out.push(')');
        }
        PatternKind::Discard => out.push_str("discard"),
        PatternKind::Not(inner) => form(out, "not", &[inner]),
        PatternKind::And(a, b) => form(out, "and", &[a, b]),
        PatternKind::Or(a, b) => form(out, "or", &[a, b]),
        PatternKind::Paren(inner) => form(out, "ppat", &[inner]),
        PatternKind::Relational { op, value } => {
            out.push_str("(rel ");
            out.push_str(op.text());
            out.push(' ');
            write_expr(out, value, text);
            out.push(')');
        }
        PatternKind::Recursive { ty, positional, properties, designation } => {
            out.push_str("(rec");
            if let Some(ty) = ty {
                out.push(' ');
                write_type(out, ty, text);
            }
            for (name, clause) in [("pos", positional), ("props", properties)] {
                let Some(subpatterns) = clause else { continue };
                out.push_str(" (");
                out.push_str(name);
                for sub in subpatterns {
                    out.push(' ');
                    if let Some(name) = &sub.name {
                        out.push_str(&compact(name.span, text));
                        out.push(':');
                    }
                    write_pattern(out, &sub.pattern, text);
                }
                out.push(')');
            }
            if let Some(designation) = designation {
                out.push(' ');
                write_designation(out, designation);
            }
            out.push(')');
        }
        PatternKind::List { patterns, designation } => {
            out.push_str("(list");
            for p in patterns {
                out.push(' ');
                write_pattern(out, p, text);
            }
            if let Some(designation) = designation {
                out.push(' ');
                write_designation(out, designation);
            }
            out.push(')');
        }
        PatternKind::Slice(None) => out.push_str("(slice)"),
        PatternKind::Slice(Some(inner)) => form(out, "slice", &[inner]),
    }
}

fn write_designation(out: &mut String, designation: &Designation) {
    match designation {
        Designation::Single { name, .. } => out.push_str(name),
        Designation::Discard(_) => out.push('_'),
        Designation::Parenthesized(parts) => {
            out.push('(');
            for (i, part) in parts.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_designation(out, part);
            }
            out.push(')');
        }
    }
}

fn write_type_args(out: &mut String, type_args: &[TypeRef], text: &str) {
    if type_args.is_empty() {
        return;
    }
    out.push('<');
    for (i, ty) in type_args.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write_type(out, ty, text);
    }
    out.push('>');
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse;

    fn render(text: &str) -> String {
        let parsed = parse(text);
        canonical(&parsed.expr.expect("parsed"), text)
    }

    #[test]
    fn literals_render_as_written_rather_than_as_stored() {
        assert_eq!(render("10.5m"), "10.5m");
        assert_eq!(render("8UL"), "8UL");
        assert_eq!(render("0xFF"), "0xFF");
        assert_eq!(render(r#""a\tb""#), r#""a\tb""#);
    }

    #[test]
    fn types_lose_their_whitespace_and_nothing_else() {
        assert_eq!(render("(List< int >)x"), "(cast List<int> x)");
        assert_eq!(render("sizeof( int )"), "(sizeof int)");
    }

    #[test]
    fn the_conditional_access_shape_is_ours_not_roslyn_s() {
        assert_eq!(render("a?.b.c"), "(. (?. a b) c)");
        assert_eq!(render("a?[0].b"), "(. (?[] a 0) b)");
    }
}
