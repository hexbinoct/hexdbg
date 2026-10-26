//! A breakpoint condition: the one place Phase 1 evaluates an operator. A condition is a
//! boolean gate on a stop, not an expression a client displays, so it needs comparisons
//! (`i == 5`, `z < 10`, `name != null`, `text == "x"`), `!`, `&&`, `||` and parentheses,
//! and nothing more; each operand is a literal or whatever `eval::evaluate` resolves
//! (identifiers, fields, array elements, statics). Anything else is refused with a
//! message the client sees on the breakpoint, the way netcoredbg reports a condition that
//! failed to execute, and the stop is taken rather than silently skipped.
//!
//! Operands are compared by their *values* read through the value layer, not by their
//! rendered text: an `int` against an integer literal numerically, a `char` against a
//! char literal by code point, a `string` against a string literal by contents, `null`
//! against a reference by nullness. An object against anything but `null` is refused,
//! since equality of two references is a Phase 3 question.

use csharp_expr::ast::{BinaryOp, Expr, ExprKind, Literal, UnaryOp};
use csharp_expr::token::TokenKind;
use csharp_expr::{lex, parse};
use icordebug::*;

use crate::frames::FrameInfo;
use crate::module::Modules;
use crate::{eval, values, Error, Result};

/// The comparisons a condition may use. The rest of C#'s operators are either the boolean
/// joins below, or not a condition's business and left to the evaluator to refuse by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cmp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl Cmp {
    fn of(op: BinaryOp) -> Option<Cmp> {
        Some(match op {
            BinaryOp::Equal => Cmp::Eq,
            BinaryOp::NotEqual => Cmp::Ne,
            BinaryOp::Less => Cmp::Lt,
            BinaryOp::LessOrEqual => Cmp::Le,
            BinaryOp::Greater => Cmp::Gt,
            BinaryOp::GreaterOrEqual => Cmp::Ge,
            _ => return None,
        })
    }

    fn text(self) -> &'static str {
        match self {
            Cmp::Eq => "==",
            Cmp::Ne => "!=",
            Cmp::Lt => "<",
            Cmp::Le => "<=",
            Cmp::Gt => ">",
            Cmp::Ge => ">=",
        }
    }
}

/// The operators a condition refuses outright, before parsing.
///
/// `=`, `&` and `|` are single characters that almost always mean the doubled form was
/// meant, and `i = 5` in a breakpoint condition is a typo for `i == 5` often enough that
/// naming the character is worth more than parsing the assignment and refusing it later.
/// Arithmetic is deliberately *not* here: `i + 1 == 2` lets the evaluator refuse `i + 1`
/// by name, which is the more useful message and the one that was recorded.
///
/// Checked on the lexer's tokens rather than the raw text, so that an operator inside a
/// string literal (`text == "a || b"`) is a string and not an operator.
fn rejected_operator(text: &str) -> Option<char> {
    let tokens = lex(text).tokens;
    tokens.iter().enumerate().find_map(|(i, token)| {
        let previous = i.checked_sub(1).map(|p| &tokens[p].kind);
        match token.kind {
            TokenKind::Eq | TokenKind::CompoundAssign(_) => Some('='),
            TokenKind::Amp => Some('&'),
            TokenKind::Pipe => Some('|'),
            // `!x` is the negation and is fine; a `!` after a value is not an operator at
            // all, and saying so beats a parse error about the token that follows it.
            TokenKind::Bang if previous.is_some_and(ends_a_value) => Some('!'),
            _ => None,
        }
    })
}

fn ends_a_value(kind: &TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Ident(_)
            | TokenKind::PseudoVar(_)
            | TokenKind::Int { .. }
            | TokenKind::Real { .. }
            | TokenKind::Decimal(_)
            | TokenKind::Char(_)
            | TokenKind::Str(_)
            | TokenKind::RParen
            | TokenKind::RBracket
    )
}

/// A value read for comparison.
#[derive(Debug, Clone, PartialEq)]
enum Val {
    Int(i128),
    Float(f64),
    Bool(bool),
    Char(u32),
    Str(String),
    Null,
    /// A reference or a struct: rendered text and type, comparable only with `null`.
    Other { type_name: String },
}

impl Val {
    fn kind(&self) -> String {
        match self {
            Val::Int(_) => "int".into(),
            Val::Float(_) => "double".into(),
            Val::Bool(_) => "bool".into(),
            Val::Char(_) => "char".into(),
            Val::Str(_) => "string".into(),
            Val::Null => "null".into(),
            Val::Other { type_name } => type_name.clone(),
        }
    }
}

/// A literal operand, read straight from the parsed tree.
///
/// The lexer has already done the hard parts — suffixes, hex, escapes, `10.5m` kept as
/// text — so this is a mapping rather than a parser. `decimal` is read as a float here,
/// which is what the old text-based reader did too and is wrong in the last digits; a
/// condition comparing decimals exactly is a Phase 3 question and no scenario asks one.
fn literal_value(literal: &Literal) -> Option<Val> {
    Some(match literal {
        Literal::Bool(b) => Val::Bool(*b),
        Literal::Null => Val::Null,
        Literal::Int { value, .. } => Val::Int(i128::try_from(*value).ok()?),
        Literal::Real { value, .. } => Val::Float(*value),
        Literal::Decimal(text) => Val::Float(text.parse::<f64>().ok()?),
        Literal::Char(c) => Val::Char(*c as u32),
        Literal::String(s) => Val::Str(s.clone()),
    })
}

/// A literal with an optional sign: `5`, `-5`, `'a'`, `"text"`, `null`. The minus belongs
/// to the literal here, which is the reading the old text-based operand reader had and the
/// one a condition wants -- `i > -1` compares against minus one, it does not negate an
/// operand the evaluator would have to resolve.
fn literal_of(expr: &Expr) -> Option<Val> {
    match &expr.kind {
        ExprKind::Literal(literal) => literal_value(literal),
        ExprKind::Unary { op: UnaryOp::Minus, operand } => match literal_of(operand)? {
            Val::Int(v) => Some(Val::Int(-v)),
            Val::Float(v) => Some(Val::Float(-v)),
            _ => None,
        },
        _ => None,
    }
}

/// The same, from text rather than from a tree. Only the unit tests need it now, as their
/// stand-in for a frame: since `eval` grew `evaluate_tree`, every real operand arrives as a
/// subtree that has already been parsed once.
#[cfg(test)]
fn literal(text: &str) -> Option<Val> {
    let parsed = parse(text);
    let expr = parsed.expr.filter(|_| parsed.diagnostics.is_empty())?;
    literal_of(&expr)
}

/// What the value layer shows for an evaluated operand, read as a comparable value.
fn from_described(value: &ComPtr<ICorDebugValue>, modules: &Modules, frame: &FrameInfo) -> Result<Val> {
    if values::is_null_reference(value) {
        return Ok(Val::Null);
    }
    let d = values::describe(value, modules, Some(&frame.frame))?;
    Ok(match d.type_name.as_str() {
        "bool" => Val::Bool(d.value == "true"),
        "sbyte" | "byte" | "short" | "ushort" | "int" | "uint" | "long" | "ulong" | "nint" | "nuint" => {
            d.value.parse::<i128>().map(Val::Int).map_err(|_| Error::Message(format!("'{}' is not an integer", d.value)))?
        }
        "float" | "double" => match d.value.as_str() {
            "NaN" => Val::Float(f64::NAN),
            "∞" => Val::Float(f64::INFINITY),
            "-∞" => Val::Float(f64::NEG_INFINITY),
            text => text.parse::<f64>().map(Val::Float).map_err(|_| Error::Message(format!("'{text}' is not a number")))?,
        },
        // `97 'a'`: the code point comes first.
        "char" => d.value.split(' ').next().and_then(|c| c.parse::<u32>().ok()).map(Val::Char).ok_or_else(|| Error::Message(format!("'{}' is not a char", d.value)))?,
        "string" => match values::string_text(value)? {
            Some(s) => Val::Str(s),
            None => Val::Null,
        },
        _ => Val::Other { type_name: d.type_name },
    })
}

fn operand(expr: &Expr, source: &str, frame: &FrameInfo, modules: &Modules) -> Result<Val> {
    if let Some(v) = literal_of(expr) {
        return Ok(v);
    }
    match eval::evaluate_tree(expr, source, frame, modules) {
        Ok(value) => from_described(&value, modules, frame),
        // A computed value with no live handle: `array.Length`, and since M1's primitive
        // evaluation anything the fold answers — `i + 1`, `!flag`, `"a" + b`. It arrives
        // rendered exactly as the value layer renders a read one, so it is read back the
        // same way rather than assumed to be an integer, which is what it used to be.
        Err(Error::Synthetic { value, type_name }) => synthetic_value(&value, &type_name),
        // The operand ran and threw (`EVALUATOR.md` section 8 question 4). The user's decision
        // of 2026-10-26: a condition that throws behaves as vsdbg's does -- the stop is taken
        // and the breakpoint says the condition failed to execute, the condition and the
        // error -- and the error is the throw, said as Visual Studio says a throw (the watch
        // window's `'<expr>' threw an exception of type '<T>'`, the operand as written), not
        // the refusal sentence "is not evaluated". Kept typed, so a reader can tell it apart.
        Err(Error::Thrown(mut thrown)) => {
            let text = expr.span.slice(source).unwrap_or(source);
            thrown.sentence = thrown.result_text(text);
            Err(Error::Thrown(thrown))
        }
        Err(e) => Err(e),
    }
}

fn synthetic_value(value: &str, type_name: &str) -> Result<Val> {
    Ok(match type_name {
        "bool" => Val::Bool(value == "true"),
        "string" => Val::Str(unquote(value)),
        // `50689 '영'`: the code point comes first.
        "char" => Val::Char(
            value
                .split(' ')
                .next()
                .and_then(|c| c.parse().ok())
                .ok_or_else(|| Error::Message(format!("'{value}' is not a char")))?,
        ),
        "float" | "double" | "decimal" => match value {
            "NaN" => Val::Float(f64::NAN),
            "\u{221e}" => Val::Float(f64::INFINITY),
            "-\u{221e}" => Val::Float(f64::NEG_INFINITY),
            text => text
                .parse()
                .map(Val::Float)
                .map_err(|_| Error::Message(format!("'{text}' is not a number")))?,
        },
        "object" if value == "null" => Val::Null,
        _ => value
            .parse::<i128>()
            .map(Val::Int)
            .map_err(|_| Error::Message(format!("'{value}' is not an integer")))?,
    })
}

/// The value layer quotes and escapes a string it shows; a comparison wants the text back.
fn unquote(rendered: &str) -> String {
    let inner = rendered.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(rendered);
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('0') => out.push('\0'),
            Some('u') => {
                let hex: String = chars.by_ref().take(4).collect();
                if let Some(decoded) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                    out.push(decoded);
                }
            }
            Some(other) => out.push(other),
            None => break,
        }
    }
    out
}

fn compare(op: Cmp, a: Val, b: Val) -> Result<bool> {
    use std::cmp::Ordering;
    let ordering: Option<Ordering> = match (&a, &b) {
        (Val::Int(x), Val::Int(y)) => Some(x.cmp(y)),
        (Val::Int(x), Val::Float(y)) => (*x as f64).partial_cmp(y),
        (Val::Float(x), Val::Int(y)) => x.partial_cmp(&(*y as f64)),
        (Val::Float(x), Val::Float(y)) => x.partial_cmp(y),
        (Val::Char(x), Val::Char(y)) => Some(x.cmp(y)),
        (Val::Char(x), Val::Int(y)) => Some((*x as i128).cmp(y)),
        (Val::Int(x), Val::Char(y)) => Some(x.cmp(&(*y as i128))),
        (Val::Bool(x), Val::Bool(y)) if matches!(op, Cmp::Eq | Cmp::Ne) => Some(x.cmp(y)),
        (Val::Str(x), Val::Str(y)) if matches!(op, Cmp::Eq | Cmp::Ne) => Some(x.cmp(y)),
        (Val::Null, Val::Null) if matches!(op, Cmp::Eq | Cmp::Ne) => Some(Ordering::Equal),
        (Val::Null, Val::Str(_))
        | (Val::Str(_), Val::Null)
        | (Val::Null, Val::Other { .. })
        | (Val::Other { .. }, Val::Null)
            if matches!(op, Cmp::Eq | Cmp::Ne) =>
        {
            Some(Ordering::Less)
        }
        _ => {
            return Err(Error::Message(format!(
                "Operator '{}' cannot be applied to operands of type '{}' and '{}'",
                op.text(),
                a.kind(),
                b.kind()
            )))
        }
    };
    // Unordered floats (NaN) compare false on everything but `!=`, as in C#.
    let Some(ordering) = ordering else { return Ok(matches!(op, Cmp::Ne)) };
    Ok(match op {
        Cmp::Eq => ordering == Ordering::Equal,
        Cmp::Ne => ordering != Ordering::Equal,
        Cmp::Lt => ordering == Ordering::Less,
        Cmp::Le => ordering != Ordering::Greater,
        Cmp::Gt => ordering == Ordering::Greater,
        Cmp::Ge => ordering != Ordering::Less,
    })
}

fn as_bool(v: &Val, op: &str) -> Result<bool> {
    match v {
        Val::Bool(b) => Ok(*b),
        other => Err(Error::Message(format!(
            "Operator '{op}' cannot be applied to an operand of type '{}'",
            other.kind()
        ))),
    }
}

/// Walk the condition's tree, evaluating the boolean structure and handing everything else
/// to `read` as source text.
///
/// The split is the whole design: a condition understands comparisons, `!`, `&&`, `||` and
/// parentheses, and *nothing else*. A node that is not one of those — `i + 1`, `a.b()`,
/// `list[0]` — is not decomposed here at all; its own source text goes to the evaluator,
/// which answers it or refuses it by name. That is why `i + 1 == 2` reports "'i + 1' is
/// not evaluated: Phase 1 supports ..." rather than something about `+`.
struct Walk<'a, F: FnMut(&Expr, &str) -> Result<Val>> {
    text: &'a str,
    read: F,
}

impl<F: FnMut(&Expr, &str) -> Result<Val>> Walk<'_, F> {
    fn malformed(&self) -> Error {
        Error::Message(format!(
            "'{}' is not a condition this debugger can evaluate: expected `operand [op operand]`, joined by && and ||",
            self.text
        ))
    }

    fn eval(&mut self, expr: &Expr) -> Result<Val> {
        if let Some(value) = literal_of(expr) {
            return Ok(value);
        }
        match &expr.kind {
            ExprKind::Paren(inner) => self.eval(inner),

            ExprKind::Unary { op: UnaryOp::Not, operand } => {
                let v = self.eval(operand)?;
                Ok(Val::Bool(!as_bool(&v, "!")?))
            }

            ExprKind::Binary { op, left, right } => {
                if let Some(cmp) = Cmp::of(*op) {
                    let a = self.eval(left)?;
                    let b = self.eval(right)?;
                    return Ok(Val::Bool(compare(cmp, a, b)?));
                }
                match op {
                    // Both sides are evaluated before joining, deliberately: a condition
                    // that cannot be read should say so whichever side the fault is on,
                    // and a breakpoint that silently skips because the right-hand side was
                    // never looked at is the failure this whole layer exists to avoid.
                    BinaryOp::LogicalAnd => {
                        let a = self.eval(left)?;
                        let b = self.eval(right)?;
                        Ok(Val::Bool(as_bool(&a, "&&")? && as_bool(&b, "&&")?))
                    }
                    BinaryOp::LogicalOr => {
                        let a = self.eval(left)?;
                        let b = self.eval(right)?;
                        Ok(Val::Bool(as_bool(&a, "||")? || as_bool(&b, "||")?))
                    }
                    // arithmetic and the rest: the evaluator's to answer or refuse
                    _ => self.operand(expr),
                }
            }

            _ => self.operand(expr),
        }
    }

    /// Hand a subtree to the evaluator.
    ///
    /// It used to be handed the operand's *text*, which the evaluator then parsed again —
    /// one extra parse per operand per hit of a conditional breakpoint, on the controller
    /// thread, in whatever loop the breakpoint sits in. `eval::evaluate_tree` takes the
    /// subtree now and the re-parse is gone. The text still goes with it, because the
    /// recorded messages quote the operand as the user wrote it (`i + 1 == 2` says
    /// "'i + 1' is not evaluated ...", not something about `+`), and slicing it here means
    /// slicing it once.
    fn operand(&mut self, expr: &Expr) -> Result<Val> {
        let Some(text) = expr.span.slice(self.text) else { return Err(self.malformed()) };
        (self.read)(expr, text)
    }
}

fn evaluate_with(text: &str, read: impl FnMut(&Expr, &str) -> Result<Val>) -> Result<bool> {
    if text.trim().is_empty() {
        return Err(Error::Message("the condition is empty".into()));
    }
    if let Some(c) = rejected_operator(text) {
        return Err(Error::Message(format!(
            "'{text}': '{c}' is not an operator a breakpoint condition supports (==, !=, <, <=, >, >=, !, &&, ||)"
        )));
    }

    let mut walk = Walk { text, read };
    let parsed = parse(text);
    let (Some(tree), true) = (parsed.expr.as_ref(), parsed.diagnostics.is_empty()) else {
        return Err(walk.malformed());
    };

    match walk.eval(tree)? {
        Val::Bool(b) => Ok(b),
        other => Err(Error::Message(format!(
            "The breakpoint condition must evaluate to a boolean operation, result type is {}",
            other.kind()
        ))),
    }
}

/// Whether `condition` holds in `frame`.
pub fn holds(condition: &str, frame: &FrameInfo, modules: &Modules) -> Result<bool> {
    evaluate_with(condition, |expr, _text| operand(expr, condition, frame, modules))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Literals only, plus a few named values a frame might hold.
    fn eval(text: &str) -> Result<bool> {
        evaluate_with(text, |_expr, op| {
            literal(op).or_else(|| match op {
                "i" => Some(Val::Int(5)),
                "z" => Some(Val::Int(5)),
                "ratio" => Some(Val::Float(1.5)),
                "c" => Some(Val::Char('a' as u32)),
                "text" => Some(Val::Str("hello".into())),
                "flag" => Some(Val::Bool(true)),
                "obj" => Some(Val::Other { type_name: "Ns.Thing".into() }),
                "nothing" => Some(Val::Null),
                "nums.Length" => Some(Val::Int(3)),
                "nums[1]" => Some(Val::Int(7)),
                _ => None,
            })
            .ok_or_else(|| Error::Message(format!("The name '{op}' does not exist in the current context")))
        })
    }

    #[test]
    fn the_upstream_conditions_are_read_as_netcoredbg_reads_them() {
        assert_eq!(eval("i==5").unwrap(), true);
        assert_eq!(eval("i>10").unwrap(), false);
        assert_eq!(eval("z<10").unwrap(), true);
        assert_eq!(eval(" i >= 5 ").unwrap(), true);
        assert_eq!(eval("i != 5").unwrap(), false);
    }

    #[test]
    fn every_operand_kind_compares_by_value() {
        assert!(eval("ratio > 1").unwrap());
        assert!(eval("ratio == 1.5").unwrap());
        assert!(eval("c == 'a'").unwrap());
        assert!(eval("c == 97").unwrap());
        assert!(eval("text == \"hello\"").unwrap());
        assert!(!eval("text == \"hel\"").unwrap());
        assert!(eval("text != null").unwrap());
        assert!(eval("nothing == null").unwrap());
        assert!(eval("obj != null").unwrap());
        assert!(eval("nums.Length == 3 && nums[1] == 7").unwrap());
        assert!(eval("flag").unwrap());
        assert!(!eval("!flag").unwrap());
        assert!(eval("i == 4 || z == 5").unwrap());
        assert!(eval("(i == 4 || z == 5) && !(text == \"x\")").unwrap());
        assert!(eval("text == \"a || b\" || true").unwrap());
        assert!(eval("i == 0x5").unwrap());
        assert!(eval("i == 5L").unwrap());
    }

    #[test]
    fn what_is_not_a_boolean_or_not_comparable_is_refused_by_name() {
        let err = |t: &str| eval(t).unwrap_err().to_string();
        assert!(err("i").contains("must evaluate to a boolean operation, result type is int"));
        assert!(err("text < \"a\"").contains("Operator '<' cannot be applied"));
        assert!(err("obj == 5").contains("cannot be applied to operands of type 'Ns.Thing' and 'int'"));
        assert!(err("i = 5").contains("not an operator"));
        assert!(err("missing == 1").contains("does not exist"));
        assert!(err("i == ").contains("not a condition"));
        assert!(err("(i == 1").contains("not a condition"));
        assert!(err("").contains("empty"));
    }
}
