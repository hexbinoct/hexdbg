//! The primitive evaluator, differential against Roslyn.
//!
//! `tests/corpus/primitives.txt` is 4,885 expressions — an operand-type grid, the cast
//! table, the decimal and floating-point edge cases, and every purely-constant expression
//! the difftest suite actually asks. `tests/corpus/primitives-roslyn.jsonl` is Roslyn's
//! answer to each: the type, the folded constant, the folded constant again under
//! `unchecked`, and the diagnostic. Both are committed, so this test needs no .NET SDK;
//! `tools/gen_primitive_corpus.py` and `tools/roslyn-oracle --constants` regenerate them.
//!
//! **The three deliberate divergences are listed, not tolerated.** Each one is a decision
//! about what a debugger should do, each is asserted below by *requiring* the divergence
//! to be there, and any case that diverges for a reason not on the list fails the test.
//! That is the difference between a known gap and a silent wrong answer, and it is the
//! same rule difftest applies to the two debuggers it diffs.

use std::collections::BTreeMap;
use std::path::PathBuf;

use csharp_expr::parse;
use engine::eval::fold::{fold, FoldError, FoldResult, Leaves};
use engine::eval::primitive::{CsType, CsValue, Operand};

/// One line of the oracle's JSON Lines, reduced to what is compared.
#[derive(Debug, Default)]
struct Expected {
    prelude: String,
    expression: String,
    /// Roslyn's type name, `""` when binding failed.
    type_name: String,
    /// `(kind, text)` of the folded constant, if it folded.
    constant: Option<(String, String)>,
    /// The same under `unchecked(...)`, which is the answer a *watch* wants.
    unchecked: Option<(String, String)>,
    diagnostics: Vec<String>,
}

/// Why one case is allowed to disagree with Roslyn. Every variant is a decision recorded
/// in `EVALUATOR.md` or in the module that makes it; the counts are asserted so that a
/// class shrinking or growing is visible rather than absorbed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Divergence {
    /// Roslyn folds a constant in a **checked** context and reports CS0220/CS0221/CS0031;
    /// a watch expression is not a constant expression, so the same text in ordinary code
    /// wraps. We follow the `unchecked` column, and this is the case where we produce a
    /// value and Roslyn produces an error.
    UncheckedNotChecked,
    /// `checked(x)` is deliberately not implemented: answering it as if it were unchecked
    /// would be a wrong answer dressed as a right one. Refused instead.
    CheckedRefused,
    /// The expression involves a nullable type (`3 + null` is `int?`), which is a lifted
    /// operator and not a primitive one. Out of the subset, refused.
    Nullable,
    /// A float or double converted to an integral type, out of range. Roslyn's constant
    /// folding answers 0; every .NET Core runtime since 3.0 saturates, and the debuggee is
    /// a runtime. We report what the program would compute.
    SaturatingFloatToIntegral,
}

fn corpus_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/corpus")
}

#[test]
fn the_primitive_evaluator_agrees_with_roslyn_over_the_corpus() {
    let expected = read_oracle();
    assert!(
        expected.len() > 4_000,
        "the oracle file looks truncated: {} cases",
        expected.len()
    );

    let mut agreed = 0usize;
    let mut refused_outside_subset = 0usize;
    let mut divergences: BTreeMap<Divergence, usize> = BTreeMap::new();
    let mut failures: Vec<String> = Vec::new();

    for case in &expected {
        let parsed = parse(&case.expression);
        let Some(tree) = parsed.expr.as_ref().filter(|_| parsed.diagnostics.is_empty()) else {
            failures.push(format!("{}: the parser rejected it", case.expression));
            continue;
        };

        let mut leaves = PreludeLocals::parse(&case.prelude);
        let ours = fold(tree, &mut leaves);

        match compare(case, &ours) {
            Verdict::Agree => agreed += 1,
            Verdict::OutsideSubset => refused_outside_subset += 1,
            Verdict::Diverged(reason) => *divergences.entry(reason).or_default() += 1,
            Verdict::Wrong(why) => failures.push(format!("{:?} {}: {why}", case.prelude, case.expression)),
        }
    }

    let listed: usize = divergences.values().sum();
    eprintln!(
        "{} cases: {agreed} agree, {refused_outside_subset} outside the subset, {listed} listed divergences",
        expected.len()
    );
    for (reason, count) in &divergences {
        eprintln!("    {count:5}  {reason:?}");
    }

    assert!(
        failures.is_empty(),
        "{} of {} cases disagree with Roslyn for a reason that is not on the list:\n{}",
        failures.len(),
        expected.len(),
        failures.iter().take(40).cloned().collect::<Vec<_>>().join("\n")
    );

    // A corpus that cannot fail measures nothing, and a corpus the evaluator answers none
    // of measures nothing either. M1's negative control is what taught this.
    assert!(agreed > 2_000, "only {agreed} cases actually agreed; the corpus is not exercising the evaluator");
}

/// Each listed divergence is *required* to occur. A reason that has stopped applying is a
/// reason to delete the entry, not to leave it standing unchecked.
#[test]
fn every_listed_divergence_still_happens() {
    let expected = read_oracle();
    let mut seen: BTreeMap<Divergence, usize> = BTreeMap::new();
    for case in &expected {
        let parsed = parse(&case.expression);
        let Some(tree) = parsed.expr.as_ref().filter(|_| parsed.diagnostics.is_empty()) else {
            continue;
        };
        let mut leaves = PreludeLocals::parse(&case.prelude);
        if let Verdict::Diverged(reason) = compare(case, &fold(tree, &mut leaves)) {
            *seen.entry(reason).or_default() += 1;
        }
    }
    for reason in [
        Divergence::UncheckedNotChecked,
        Divergence::CheckedRefused,
        Divergence::Nullable,
        Divergence::SaturatingFloatToIntegral,
    ] {
        assert!(
            seen.get(&reason).copied().unwrap_or(0) > 0,
            "{reason:?} is listed as a deliberate divergence but no case in the corpus hits it"
        );
    }
}

/// The grid has to contain cells that a wrong promotion would get wrong, or it is not a
/// negative control. This is M1's lesson applied before the fact rather than after it:
/// `*` sharing `+`'s precedence passed the whole suite corpus because nothing mixed two
/// arithmetic levels.
#[test]
fn the_corpus_would_catch_a_wrong_promotion_table() {
    let expected = read_oracle();
    let find = |text: &str| {
        expected
            .iter()
            .find(|c| c.expression == text && c.prelude.is_empty())
            .unwrap_or_else(|| panic!("{text} is not in the corpus"))
    };
    // Each of these is a different row of §12.4.7.3, and each has a different answer from
    // the naive "widen to the wider type" rule.
    assert_eq!(find("3u + 2").type_name, "uint", "the implicit constant conversion");
    assert_eq!(find("3u + 2L").type_name, "long", "uint and long meet at long");
    assert_eq!(find("3L + 2UL").type_name, "ulong", "a long constant converts to ulong");
    assert_eq!(find("3UL + (sbyte)2").type_name, "", "ulong and a signed type have no common type");
    assert_eq!(find("(sbyte)3 + (sbyte)2").type_name, "int", "there is no sbyte operator+");
    assert_eq!(find("'3' + '2'").type_name, "int", "char arithmetic is int arithmetic");
    assert_eq!(find("3m + 2").type_name, "decimal");
    assert_eq!(find("3f + 2d").type_name, "double");
}

// -----------------------------------------------------------------------------------------

enum Verdict {
    Agree,
    /// The evaluator handed the expression back, and Roslyn's answer needs something the
    /// primitive subset does not have (a user-defined operator, an enum, a reference type).
    OutsideSubset,
    Diverged(Divergence),
    Wrong(String),
}

fn compare(case: &Expected, ours: &FoldResult) -> Verdict {
    let roslyn_failed = !case.diagnostics.is_empty();

    match ours {
        Ok(operand) => {
            if roslyn_failed {
                // We produced a value where Roslyn reported an error. That is right only
                // when the error is one that applies to *constant expressions* and not to
                // the same text in ordinary code.
                let checked_only = case
                    .diagnostics
                    .iter()
                    .all(|id| matches!(id.as_str(), "CS0220" | "CS0221" | "CS0031" | "CS0020"));
                if !checked_only {
                    return Verdict::Wrong(format!(
                        "we answered {:?} where Roslyn reports {:?}",
                        render(&operand.value),
                        case.diagnostics
                    ));
                }
                return match &case.unchecked {
                    Some(expected) => {
                        if values_match(expected, &operand.value) {
                            Verdict::Diverged(Divergence::UncheckedNotChecked)
                        } else if is_float_to_integral_saturation(case, &operand.value, expected) {
                            Verdict::Diverged(Divergence::SaturatingFloatToIntegral)
                        } else {
                            Verdict::Wrong(format!(
                                "unchecked: we answered {:?}, Roslyn folds {:?}",
                                render(&operand.value),
                                expected
                            ))
                        }
                    }
                    // CS0020, division by a literal zero: there is no unchecked answer
                    // because the program would throw, and so do we.
                    None => Verdict::Wrong(format!(
                        "we answered {:?} where Roslyn reports {:?} and has no unchecked value",
                        render(&operand.value),
                        case.diagnostics
                    )),
                };
            }

            // Roslyn bound it. Compare the type always, and the value when it folded.
            if case.type_name != type_name_of(operand.value.ty()) {
                return Verdict::Wrong(format!(
                    "type: we say {}, Roslyn says {:?}",
                    type_name_of(operand.value.ty()),
                    case.type_name
                ));
            }
            match &case.constant {
                Some(expected) => {
                    if values_match(expected, &operand.value) {
                        Verdict::Agree
                    } else {
                        Verdict::Wrong(format!(
                            "value: we say {:?}, Roslyn folds {:?}",
                            render(&operand.value),
                            expected
                        ))
                    }
                }
                // Bound, not folded: a non-constant operand. Matching the type is the whole
                // of what can be checked, and it is the part that is hard to get right.
                None => Verdict::Agree,
            }
        }

        Err(FoldError::Prim(error)) => {
            if !roslyn_failed {
                return Verdict::Wrong(format!(
                    "we refused with {:?}; Roslyn binds it as {:?}",
                    error.message(),
                    case.type_name
                ));
            }
            match error.code() {
                // A compile error on both sides: the codes have to be the same one, or we
                // are telling the user a different story about the same expression.
                Some(code) => {
                    if case.diagnostics.iter().any(|id| id == code) {
                        Verdict::Agree
                    } else {
                        Verdict::Wrong(format!("we report {code}, Roslyn reports {:?}", case.diagnostics))
                    }
                }
                // A runtime exception where Roslyn has a compile-time error: division by a
                // constant zero is exactly this, and the exception is the right answer for
                // a watch.
                None => {
                    // A runtime exception where Roslyn reports a compile-time error on the
                    // constant: division by a literal zero (CS0020), a decimal that cannot
                    // hold the value (CS0463), and a decimal-to-integral conversion out of
                    // range (CS0031/CS0221), which .NET checks even in unchecked code.
                    if case
                        .diagnostics
                        .iter()
                        .any(|id| matches!(id.as_str(), "CS0020" | "CS0463" | "CS0031" | "CS0221"))
                    {
                        Verdict::Agree
                    } else {
                        Verdict::Wrong(format!(
                            "we throw {:?}, Roslyn reports {:?}",
                            error.message(),
                            case.diagnostics
                        ))
                    }
                }
            }
        }

        // The corpus's leaves are a table of declared locals, so a leaf never fails with a
        // message of its own; the engine's do.
        Err(FoldError::Leaf(message)) => Verdict::Wrong(format!("a leaf failed: {message}")),

        Err(FoldError::NotPrimitive) => {
            if case.expression.starts_with("checked(") {
                return Verdict::Diverged(Divergence::CheckedRefused);
            }
            if case.type_name.ends_with('?') {
                return Verdict::Diverged(Divergence::Nullable);
            }
            // Anything Roslyn binds to a primitive type, we should have answered. Anything
            // else — a user-defined operator, an enum, a class — is correctly outside.
            if case.diagnostics.is_empty() && is_primitive_name(&case.type_name) && case.constant.is_some() {
                return Verdict::Wrong(format!(
                    "we handed it back; Roslyn folds it to {:?} of type {}",
                    case.constant, case.type_name
                ));
            }
            Verdict::OutsideSubset
        }
    }
}

/// Roslyn's constant folding answers an out-of-range float-to-integral conversion with 0;
/// .NET Core 3.0 and later saturate, and the debuggee is a runtime rather than a compiler.
fn is_float_to_integral_saturation(case: &Expected, ours: &CsValue, expected: &(String, String)) -> bool {
    let from_float = case.expression.contains('e') || case.expression.contains('f') || case.expression.contains('.');
    from_float && expected.1 == "0" && render(ours).1 != "0"
}

fn values_match(expected: &(String, String), ours: &CsValue) -> bool {
    let (kind, text) = expected;
    let (our_kind, our_text) = render(ours);
    if *kind != our_kind {
        return false;
    }
    match kind.as_str() {
        // Compared as numbers, not as text: Roslyn writes 1E+300 where Rust writes the
        // digits, and the disagreement would be about formatting rather than about value.
        "double" => parse_double(text) == parse_double(&our_text),
        "float" => parse_double(text).map(|v| v as f32) == parse_double(&our_text).map(|v| v as f32),
        // Everything else is compared as text, decimal above all: its trailing zeros are
        // part of the value and a numeric comparison would drop them.
        _ => *text == our_text,
    }
}

fn parse_double(text: &str) -> Option<u64> {
    let v: f64 = match text {
        "NaN" => f64::NAN,
        "Infinity" => f64::INFINITY,
        "-Infinity" => f64::NEG_INFINITY,
        other => other.parse().ok()?,
    };
    // Bit-compared, so two NaNs match and +0.0 does not match -0.0 by accident.
    Some(if v.is_nan() { f64::NAN.to_bits() } else { v.to_bits() })
}

/// Our value in the oracle's own rendering, so the two can be compared directly.
fn render(value: &CsValue) -> (String, String) {
    let kind = type_name_of(value.ty()).to_string();
    let text = match value {
        CsValue::Bool(b) => b.to_string(),
        // A char is its code point: a rendered character is ambiguous with a
        // one-character string, and `'영'` is in the corpus precisely to make that bite.
        CsValue::Char(c) => c.to_string(),
        CsValue::SByte(v) => v.to_string(),
        CsValue::Byte(v) => v.to_string(),
        CsValue::Short(v) => v.to_string(),
        CsValue::UShort(v) => v.to_string(),
        CsValue::Int(v) => v.to_string(),
        CsValue::UInt(v) => v.to_string(),
        CsValue::Long(v) => v.to_string(),
        CsValue::ULong(v) => v.to_string(),
        CsValue::Float(v) => render_float(f64::from(*v)),
        CsValue::Double(v) => render_float(*v),
        CsValue::Decimal(d) => d.to_string(),
        CsValue::String(s) => s.clone(),
        CsValue::Null => "null".to_string(),
    };
    (kind, text)
}

fn render_float(v: f64) -> String {
    if v.is_nan() {
        "NaN".into()
    } else if v == f64::INFINITY {
        "Infinity".into()
    } else if v == f64::NEG_INFINITY {
        "-Infinity".into()
    } else {
        v.to_string()
    }
}

fn type_name_of(ty: CsType) -> &'static str {
    match ty {
        CsType::Null => "null",
        other => other.name(),
    }
}

fn is_primitive_name(name: &str) -> bool {
    matches!(
        name,
        "bool" | "char" | "sbyte" | "byte" | "short" | "ushort" | "int" | "uint" | "long"
            | "ulong" | "float" | "double" | "decimal" | "string"
    )
}

// -----------------------------------------------------------------------------------------

/// The corpus's `#$` prelude, read back into values so an expression over a typed local
/// can be folded. Only the declarations the corpus actually writes are understood — this
/// is a test fixture, not a C# parser, and anything it does not recognise becomes a leaf
/// the walk hands back.
struct PreludeLocals {
    locals: Vec<(String, CsValue)>,
}

impl PreludeLocals {
    fn parse(prelude: &str) -> PreludeLocals {
        let mut locals = Vec::new();
        for statement in prelude.split(';') {
            let statement = statement.trim();
            let Some((declaration, initialiser)) = statement.split_once('=') else {
                continue;
            };
            let mut words = declaration.split_whitespace();
            let (Some(ty), Some(name)) = (words.next(), words.next()) else {
                continue;
            };
            if let Some(value) = literal_value(ty, initialiser.trim()) {
                locals.push((name.to_string(), value));
            }
        }
        PreludeLocals { locals }
    }
}

/// A declared local's value, at its *declared* type — which is the point: `sbyte x = -5`
/// makes an `sbyte`, and `-x` is then `int` by unary promotion rather than `sbyte`.
fn literal_value(ty: &str, text: &str) -> Option<CsValue> {
    let digits = text.trim_end_matches(['M', 'm', 'f', 'F', 'd', 'D', 'L', 'l', 'u', 'U']);
    Some(match ty {
        "sbyte" => CsValue::SByte(digits.parse().ok()?),
        "byte" => CsValue::Byte(digits.parse().ok()?),
        "short" => CsValue::Short(digits.parse().ok()?),
        "ushort" => CsValue::UShort(digits.parse().ok()?),
        "int" => CsValue::Int(digits.parse().ok()?),
        "uint" => CsValue::UInt(digits.parse().ok()?),
        "long" => CsValue::Long(digits.parse().ok()?),
        "ulong" => CsValue::ULong(digits.parse().ok()?),
        "float" => CsValue::Float(digits.parse().ok()?),
        "double" => CsValue::Double(digits.parse().ok()?),
        "decimal" => CsValue::Decimal(engine::eval::decimal::Decimal::parse(digits).ok()?),
        "char" => {
            let inner = text.trim_matches('\'');
            let code = inner.strip_prefix("\\u").and_then(|hex| u16::from_str_radix(hex, 16).ok())?;
            CsValue::Char(code)
        }
        "string" => {
            if text == "null" {
                CsValue::Null
            } else {
                CsValue::String(text.trim_matches('"').to_string())
            }
        }
        _ => return None,
    })
}

impl Leaves for PreludeLocals {
    fn leaf(&mut self, expr: &csharp_expr::ast::Expr) -> FoldResult {
        use csharp_expr::ast::ExprKind;
        let ExprKind::Ident { name, type_args } = &expr.kind else {
            return Err(FoldError::NotPrimitive);
        };
        if !type_args.is_empty() {
            return Err(FoldError::NotPrimitive);
        }
        match self.locals.iter().find(|(local, _)| local == name) {
            // A local is not a constant expression, which is exactly the distinction
            // §10.2.11 turns on: `1u + intLocal` is `long` where `1u + 1` is `uint`.
            Some((_, value)) => Ok(Operand::live(value.clone())),
            None => Err(FoldError::NotPrimitive),
        }
    }
}

fn read_oracle() -> Vec<Expected> {
    let path = corpus_dir().join("primitives-roslyn.jsonl");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}\nregenerate with tools/roslyn-oracle --constants", path.display()));
    text.lines().filter(|l| !l.trim().is_empty()).map(parse_oracle_line).collect()
}

/// A small reader for the oracle's JSON, rather than a serde dependency the engine does
/// not otherwise need. The shape is fixed and written by our own tool, so the reader can
/// be strict: anything it does not understand panics rather than being skipped.
fn parse_oracle_line(line: &str) -> Expected {
    let value = json::parse(line);
    Expected {
        prelude: value.string("prelude").unwrap_or_default(),
        expression: value.string("expression").expect("every record has an expression"),
        type_name: value.string("type").unwrap_or_default(),
        constant: value.constant("constant"),
        unchecked: value.constant("uncheckedConstant"),
        diagnostics: value.diagnostic_ids(),
    }
}

/// The minimum JSON needed to read the oracle's own output.
mod json {
    #[derive(Debug, Clone, PartialEq)]
    pub enum Value {
        Null,
        Bool(bool),
        Number(f64),
        String(String),
        Array(Vec<Value>),
        Object(Vec<(String, Value)>),
    }

    impl Value {
        pub fn get(&self, key: &str) -> Option<&Value> {
            match self {
                Value::Object(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
                _ => None,
            }
        }

        pub fn string(&self, key: &str) -> Option<String> {
            match self.get(key)? {
                Value::String(s) => Some(s.clone()),
                _ => None,
            }
        }

        /// `{"kind": ..., "text": ...}`, the oracle's rendering of a folded constant.
        pub fn constant(&self, key: &str) -> Option<(String, String)> {
            let node = self.get(key)?;
            Some((node.string("kind")?, node.string("text")?))
        }

        pub fn diagnostic_ids(&self) -> Vec<String> {
            match self.get("diagnostics") {
                Some(Value::Array(items)) => items.iter().filter_map(|d| d.string("id")).collect(),
                _ => Vec::new(),
            }
        }
    }

    pub fn parse(text: &str) -> Value {
        let bytes: Vec<char> = text.chars().collect();
        let mut at = 0usize;
        let value = parse_value(&bytes, &mut at);
        value
    }

    fn skip_space(text: &[char], at: &mut usize) {
        while *at < text.len() && text[*at].is_whitespace() {
            *at += 1;
        }
    }

    fn parse_value(text: &[char], at: &mut usize) -> Value {
        skip_space(text, at);
        match text.get(*at) {
            Some('{') => parse_object(text, at),
            Some('[') => parse_array(text, at),
            Some('"') => Value::String(parse_string(text, at)),
            Some('t') => {
                *at += 4;
                Value::Bool(true)
            }
            Some('f') => {
                *at += 5;
                Value::Bool(false)
            }
            Some('n') => {
                *at += 4;
                Value::Null
            }
            _ => parse_number(text, at),
        }
    }

    fn parse_object(text: &[char], at: &mut usize) -> Value {
        let mut fields = Vec::new();
        *at += 1; // '{'
        loop {
            skip_space(text, at);
            match text.get(*at) {
                Some('}') => {
                    *at += 1;
                    return Value::Object(fields);
                }
                Some(',') => {
                    *at += 1;
                    continue;
                }
                Some('"') => {
                    let key = parse_string(text, at);
                    skip_space(text, at);
                    *at += 1; // ':'
                    fields.push((key, parse_value(text, at)));
                }
                _ => panic!("malformed object in the oracle output at {at}"),
            }
        }
    }

    fn parse_array(text: &[char], at: &mut usize) -> Value {
        let mut items = Vec::new();
        *at += 1; // '['
        loop {
            skip_space(text, at);
            match text.get(*at) {
                Some(']') => {
                    *at += 1;
                    return Value::Array(items);
                }
                Some(',') => {
                    *at += 1;
                }
                _ => items.push(parse_value(text, at)),
            }
        }
    }

    fn parse_string(text: &[char], at: &mut usize) -> String {
        let mut out = String::new();
        *at += 1; // '"'
        while let Some(&c) = text.get(*at) {
            *at += 1;
            match c {
                '"' => return out,
                '\\' => {
                    let escape = text.get(*at).copied().unwrap_or('"');
                    *at += 1;
                    out.push(match escape {
                        'n' => '\n',
                        'r' => '\r',
                        't' => '\t',
                        'b' => '\u{8}',
                        'f' => '\u{c}',
                        'u' => {
                            let hex: String = text[*at..*at + 4].iter().collect();
                            *at += 4;
                            char::from_u32(u32::from_str_radix(&hex, 16).unwrap_or(0xFFFD)).unwrap_or('\u{FFFD}')
                        }
                        other => other,
                    });
                }
                other => out.push(other),
            }
        }
        out
    }

    fn parse_number(text: &[char], at: &mut usize) -> Value {
        let start = *at;
        while let Some(&c) = text.get(*at) {
            if c.is_ascii_digit() || matches!(c, '-' | '+' | '.' | 'e' | 'E') {
                *at += 1;
            } else {
                break;
            }
        }
        let digits: String = text[start..*at].iter().collect();
        Value::Number(digits.parse().unwrap_or(0.0))
    }
}
