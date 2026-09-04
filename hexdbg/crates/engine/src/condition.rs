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

use icordebug::*;

use crate::frames::FrameInfo;
use crate::module::Modules;
use crate::{eval, values, Error, Result};

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Operand(String),
    Not,
    And,
    Or,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Open,
    Close,
}

/// Split a condition into operands and operators. Quotes and brackets are respected, so a
/// string literal may hold an operator and an indexer a comma; a `(` that follows operand
/// text belongs to that operand (a call, which the evaluator will refuse by name).
fn tokenize(text: &str) -> Result<Vec<Tok>> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut buf = String::new();
    let mut i = 0;
    let flush = |buf: &mut String, out: &mut Vec<Tok>| {
        let t = buf.trim();
        if !t.is_empty() {
            out.push(Tok::Operand(t.to_string()));
        }
        buf.clear();
    };
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        match c {
            '"' | '\'' => {
                // A literal, verbatim, through to its closing quote.
                let quote = c;
                buf.push(c);
                i += 1;
                while i < chars.len() {
                    buf.push(chars[i]);
                    if chars[i] == '\\' && i + 1 < chars.len() {
                        buf.push(chars[i + 1]);
                        i += 2;
                        continue;
                    }
                    if chars[i] == quote {
                        break;
                    }
                    i += 1;
                }
                i += 1;
            }
            '[' => {
                // An indexer, through to its closing bracket.
                let mut depth = 0;
                while i < chars.len() {
                    buf.push(chars[i]);
                    depth += match chars[i] {
                        '[' => 1,
                        ']' => -1,
                        _ => 0,
                    };
                    i += 1;
                    if depth == 0 {
                        break;
                    }
                }
            }
            '(' if buf.trim().is_empty() => {
                flush(&mut buf, &mut out);
                out.push(Tok::Open);
                i += 1;
            }
            '(' => {
                // A call's argument list: part of the operand, and the evaluator's to refuse.
                let mut depth = 0;
                while i < chars.len() {
                    buf.push(chars[i]);
                    depth += match chars[i] {
                        '(' => 1,
                        ')' => -1,
                        _ => 0,
                    };
                    i += 1;
                    if depth == 0 {
                        break;
                    }
                }
            }
            ')' => {
                flush(&mut buf, &mut out);
                out.push(Tok::Close);
                i += 1;
            }
            '&' if next == Some('&') => {
                flush(&mut buf, &mut out);
                out.push(Tok::And);
                i += 2;
            }
            '|' if next == Some('|') => {
                flush(&mut buf, &mut out);
                out.push(Tok::Or);
                i += 2;
            }
            '=' if next == Some('=') => {
                flush(&mut buf, &mut out);
                out.push(Tok::Eq);
                i += 2;
            }
            '!' if next == Some('=') => {
                flush(&mut buf, &mut out);
                out.push(Tok::Ne);
                i += 2;
            }
            '<' if next == Some('=') => {
                flush(&mut buf, &mut out);
                out.push(Tok::Le);
                i += 2;
            }
            '>' if next == Some('=') => {
                flush(&mut buf, &mut out);
                out.push(Tok::Ge);
                i += 2;
            }
            '<' => {
                flush(&mut buf, &mut out);
                out.push(Tok::Lt);
                i += 1;
            }
            '>' => {
                flush(&mut buf, &mut out);
                out.push(Tok::Gt);
                i += 1;
            }
            '!' if buf.trim().is_empty() => {
                out.push(Tok::Not);
                i += 1;
            }
            '=' | '&' | '|' | '!' => {
                return Err(Error::Message(format!("'{text}': '{c}' is not an operator a breakpoint condition supports (==, !=, <, <=, >, >=, !, &&, ||)")));
            }
            _ => {
                buf.push(c);
                i += 1;
            }
        }
    }
    flush(&mut buf, &mut out);
    Ok(out)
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

/// A literal, when the operand is one.
fn literal(text: &str) -> Option<Val> {
    match text {
        "true" => return Some(Val::Bool(true)),
        "false" => return Some(Val::Bool(false)),
        "null" => return Some(Val::Null),
        _ => {}
    }
    if let Some(inner) = text.strip_prefix('"').and_then(|t| t.strip_suffix('"')) {
        return Some(Val::Str(unescape(inner)));
    }
    if let Some(inner) = text.strip_prefix('\'').and_then(|t| t.strip_suffix('\'')) {
        let s = unescape(inner);
        let mut it = s.chars();
        return match (it.next(), it.next()) {
            (Some(c), None) => Some(Val::Char(c as u32)),
            _ => None,
        };
    }
    let lower = text.to_ascii_lowercase();
    let (negative, body) = match lower.strip_prefix('-') {
        Some(rest) => (true, rest.to_string()),
        None => (false, lower.clone()),
    };
    if let Some(hex) = body.strip_prefix("0x") {
        let digits = hex.trim_end_matches(['u', 'l']);
        return i128::from_str_radix(digits, 16).ok().map(|v| Val::Int(if negative { -v } else { v }));
    }
    let numeric = body.trim_end_matches(['u', 'l', 'f', 'd', 'm']);
    if numeric.is_empty() || !numeric.chars().next().map_or(false, |c| c.is_ascii_digit() || c == '.') {
        return None;
    }
    if let Ok(v) = numeric.parse::<i128>() {
        if !body.ends_with('f') && !body.ends_with('d') && !body.ends_with('m') {
            return Some(Val::Int(if negative { -v } else { v }));
        }
    }
    numeric.parse::<f64>().ok().map(|v| Val::Float(if negative { -v } else { v }))
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('0') => out.push('\0'),
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('\'') => out.push('\''),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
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

fn operand(text: &str, frame: &FrameInfo, modules: &Modules) -> Result<Val> {
    if let Some(v) = literal(text) {
        return Ok(v);
    }
    match eval::evaluate(text, frame, modules) {
        Ok(value) => from_described(&value, modules, frame),
        // `array.Length`: a computed integer.
        Err(Error::Synthetic { value, .. }) => value.parse::<i128>().map(Val::Int).map_err(|_| Error::Message(format!("'{value}' is not an integer"))),
        Err(e) => Err(e),
    }
}

fn compare(op: &Tok, a: Val, b: Val) -> Result<bool> {
    use std::cmp::Ordering;
    let ordering: Option<Ordering> = match (&a, &b) {
        (Val::Int(x), Val::Int(y)) => Some(x.cmp(y)),
        (Val::Int(x), Val::Float(y)) => (*x as f64).partial_cmp(y),
        (Val::Float(x), Val::Int(y)) => x.partial_cmp(&(*y as f64)),
        (Val::Float(x), Val::Float(y)) => x.partial_cmp(y),
        (Val::Char(x), Val::Char(y)) => Some(x.cmp(y)),
        (Val::Char(x), Val::Int(y)) => Some((*x as i128).cmp(y)),
        (Val::Int(x), Val::Char(y)) => Some(x.cmp(&(*y as i128))),
        (Val::Bool(x), Val::Bool(y)) if matches!(op, Tok::Eq | Tok::Ne) => Some(x.cmp(y)),
        (Val::Str(x), Val::Str(y)) if matches!(op, Tok::Eq | Tok::Ne) => Some(x.cmp(y)),
        (Val::Null, Val::Null) if matches!(op, Tok::Eq | Tok::Ne) => Some(Ordering::Equal),
        (Val::Null, Val::Str(_)) | (Val::Str(_), Val::Null) | (Val::Null, Val::Other { .. }) | (Val::Other { .. }, Val::Null) if matches!(op, Tok::Eq | Tok::Ne) => Some(Ordering::Less),
        _ => {
            return Err(Error::Message(format!(
                "Operator '{}' cannot be applied to operands of type '{}' and '{}'",
                op_text(op),
                a.kind(),
                b.kind()
            )))
        }
    };
    // Unordered floats (NaN) compare false on everything but `!=`, as in C#.
    let Some(ordering) = ordering else { return Ok(matches!(op, Tok::Ne)) };
    Ok(match op {
        Tok::Eq => ordering == Ordering::Equal,
        Tok::Ne => ordering != Ordering::Equal,
        Tok::Lt => ordering == Ordering::Less,
        Tok::Le => ordering != Ordering::Greater,
        Tok::Gt => ordering == Ordering::Greater,
        Tok::Ge => ordering != Ordering::Less,
        _ => unreachable!(),
    })
}

fn op_text(op: &Tok) -> &'static str {
    match op {
        Tok::Eq => "==",
        Tok::Ne => "!=",
        Tok::Lt => "<",
        Tok::Le => "<=",
        Tok::Gt => ">",
        Tok::Ge => ">=",
        Tok::And => "&&",
        Tok::Or => "||",
        Tok::Not => "!",
        _ => "?",
    }
}

/// Recursive descent over the tokens: `or := and ('||' and)*`, `and := not ('&&' not)*`,
/// `not := '!' not | cmp`, `cmp := primary (op primary)?`, `primary := '(' or ')' | operand`.
/// Every operand is read through `read`, so the parser can be tested on literals alone.
struct Parser<'a, F: FnMut(&str) -> Result<Val>> {
    toks: &'a [Tok],
    pos: usize,
    read: F,
    text: &'a str,
}

impl<'a, F: FnMut(&str) -> Result<Val>> Parser<'a, F> {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn bump(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).cloned();
        self.pos += 1;
        t
    }

    fn malformed(&self) -> Error {
        Error::Message(format!("'{}' is not a condition this debugger can evaluate: expected `operand [op operand]`, joined by && and ||", self.text))
    }

    fn or(&mut self) -> Result<Val> {
        let mut left = self.and()?;
        while self.peek() == Some(&Tok::Or) {
            self.bump();
            let right = self.and()?;
            left = Val::Bool(as_bool(&left, "||")? || as_bool(&right, "||")?);
        }
        Ok(left)
    }

    fn and(&mut self) -> Result<Val> {
        let mut left = self.not()?;
        while self.peek() == Some(&Tok::And) {
            self.bump();
            let right = self.not()?;
            left = Val::Bool(as_bool(&left, "&&")? && as_bool(&right, "&&")?);
        }
        Ok(left)
    }

    fn not(&mut self) -> Result<Val> {
        if self.peek() == Some(&Tok::Not) {
            self.bump();
            let v = self.not()?;
            return Ok(Val::Bool(!as_bool(&v, "!")?));
        }
        self.cmp()
    }

    fn cmp(&mut self) -> Result<Val> {
        let left = self.primary()?;
        match self.peek() {
            Some(op @ (Tok::Eq | Tok::Ne | Tok::Lt | Tok::Le | Tok::Gt | Tok::Ge)) => {
                let op = op.clone();
                self.bump();
                let right = self.primary()?;
                Ok(Val::Bool(compare(&op, left, right)?))
            }
            _ => Ok(left),
        }
    }

    fn primary(&mut self) -> Result<Val> {
        match self.bump() {
            Some(Tok::Open) => {
                let v = self.or()?;
                if self.bump() != Some(Tok::Close) {
                    return Err(self.malformed());
                }
                Ok(v)
            }
            Some(Tok::Operand(text)) => (self.read)(&text),
            _ => Err(self.malformed()),
        }
    }
}

fn as_bool(v: &Val, op: &str) -> Result<bool> {
    match v {
        Val::Bool(b) => Ok(*b),
        other => Err(Error::Message(format!("Operator '{op}' cannot be applied to an operand of type '{}'", other.kind()))),
    }
}

fn evaluate_with(text: &str, read: impl FnMut(&str) -> Result<Val>) -> Result<bool> {
    let toks = tokenize(text)?;
    if toks.is_empty() {
        return Err(Error::Message("the condition is empty".into()));
    }
    let mut parser = Parser { toks: &toks, pos: 0, read, text };
    let v = parser.or()?;
    if parser.pos != toks.len() {
        return Err(parser.malformed());
    }
    match v {
        Val::Bool(b) => Ok(b),
        other => Err(Error::Message(format!("The breakpoint condition must evaluate to a boolean operation, result type is {}", other.kind()))),
    }
}

/// Whether `condition` holds in `frame`.
pub fn holds(condition: &str, frame: &FrameInfo, modules: &Modules) -> Result<bool> {
    evaluate_with(condition, |text| operand(text, frame, modules))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Literals only, plus a few named values a frame might hold.
    fn eval(text: &str) -> Result<bool> {
        evaluate_with(text, |op| {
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
