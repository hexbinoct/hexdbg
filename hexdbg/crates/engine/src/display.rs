//! `[DebuggerDisplay]`: ROADMAP §4C, the first Phase 2 presentation surface after
//! `$exception`.
//!
//! A type may carry `[DebuggerDisplay("{Amount} {Currency,nq}")]`, and an engine that
//! honours it shows `12.5 USD` where one that does not shows `{Ns.Money}`. netcoredbg
//! honours none of the three presentation attributes; sharpdbg honours this one, so it is
//! the reference this was measured against (`difftest/scenarios/display.json`,
//! `difftest/README.md` "DebuggerDisplay"). The rules below are the ones that measurement
//! settled, each of them a place the two disagree:
//!
//! * A fragment's value is rendered the way the debugger renders any value, so a string
//!   is quoted; `,nq` is what removes the quotes. sharpdbg never quotes, which makes the
//!   specifier a no-op there and `{Name}` indistinguishable from `{Name,nq}`.
//! * `\{` and `\}` are literal braces. sharpdbg compiles the string as an interpolated
//!   string and fails the whole value on the escape.
//! * A fragment that names nothing puts its error in *that fragment's* place and the rest
//!   of the string still renders. sharpdbg replaces the whole value with the error.
//! * The attribute is `Inherited = true`, so a derived type with none of its own shows its
//!   base's. sharpdbg looks only at the type itself.
//! * A fragment holding an object is rendered by *its* display, so displays compose
//!   (`box of 1 EUR`). A type already being rendered further up is not re-entered, which
//!   is what stops `[DebuggerDisplay("cycle {Other}")]` on a self-reference.
//! * `Type =` renames the type column. `Name =` is deliberately not applied to a variable's
//!   name (see `render`).
//!
//! **A fragment the engine cannot evaluate yet is not an error the user should read.**
//! Properties with a body and method calls need func-eval, which is Phase 3; when a
//! fragment needs one, the whole display is abandoned and the value renders as `{Ns.Type}`
//! — the answer netcoredbg gives — rather than smearing a Phase 3 notice across every
//! `List<T>` in the locals, whose own CoreLib display is `Count = {Count}`. A fragment that
//! fails for a reason that is about the *program* (no such member, a null on the path) is
//! shown, because that is information.
//!
//! **A fragment that is not a member path** -- an index (`{Items[0]}`), an operator
//! (`{Count + 1}`, `{A == B}`), a call with arguments (`{Format(2)}`) -- is a C# expression,
//! evaluated by the evaluator with the value as `this`, as Visual Studio evaluates one: in
//! the scope of an instance method of the value's type (`frames::TypeScope`), so `Count` is
//! `this.Count` and the stopped method's locals are not in scope. It follows step 4's rules
//! (`fragment_value`), and under `never` it abandons the display exactly as before.

use icordebug::*;

use crate::eval::getter::Got;
use crate::module::Modules;
use crate::values;
use crate::{Error, Result};

const ATTRIBUTE: &str = "System.Diagnostics.DebuggerDisplayAttribute";

/// How deep displays may compose before the default rendering takes over. The type stack
/// already stops a cycle; this stops a long chain of distinct types from costing a stop's
/// worth of reads for one line of text.
const MAX_DEPTH: usize = 4;

/// What a type's `[DebuggerDisplay]` says.
pub struct Spec {
    pub display: String,
    /// `Type =`, the type column's replacement.
    pub type_name: Option<String>,
}

/// The type's own key — the module and token of the most derived type, which is what the
/// render stack is keyed on — and the attribute declared on it or, failing that, on the
/// nearest base that declares one: `DebuggerDisplayAttribute` is `Inherited = true`.
///
/// One hierarchy walk answers both, and `describe` runs this for every object value in a
/// scope, so it stays one.
pub fn lookup(ty: &ComPtr<ICorDebugType>, modules: &Modules) -> Option<((usize, u32), Option<Spec>)> {
    let chain = values::hierarchy(ty, modules).ok()?;
    let (_, _, first_module, first_token) = *chain.first()?;
    let mut spec = None;
    for (_, _, module_idx, token) in chain {
        let Some(module) = modules.get(module_idx) else { continue };
        if let Some(blob) = module.metadata.custom_attribute(token, ATTRIBUTE) {
            if let Some(found) = parse_blob(&blob) {
                spec = Some(found);
                break;
            }
        }
    }
    Some(((first_module, first_token), spec))
}

/// Render `spec.display` against `value`. `None` means "no display": a fragment needed
/// something this engine cannot evaluate yet, so the caller's default rendering stands.
///
/// `stack` holds the type tokens being rendered further up, so a display that names a
/// value of its own type renders that value plainly instead of recursing.
pub fn render(
    spec: &Spec,
    value: &ComPtr<ICorDebugValue>,
    modules: &Modules,
    frame: Option<&ComPtr<ICorDebugFrame>>,
    stack: &mut Vec<(usize, u32)>,
) -> Option<String> {
    let mut out = String::new();
    for fragment in parse_format(&spec.display) {
        match fragment {
            Fragment::Literal(text) => out.push_str(&text),
            Fragment::Expr { expr, nq } => match fragment_text(value, &expr, nq, modules, frame, stack) {
                Ok(text) => out.push_str(&text),
                // Ours to fix, not the user's to read: give up on the whole display.
                Err(Error::Unsupported(_)) => return None,
                Err(e) => out.push_str(&format!("<error: {e}>")),
            },
        }
    }
    Some(out)
}

/// Render `spec.display` with each fragment answered by `fragment` (its expression and
/// whether `,nq` was given): for a value with no live handle, a struct copy the evaluation
/// holds (`values::StructCopy`). `None` from a fragment abandons the display, as an
/// unsupported fragment does in `render`.
pub(crate) fn render_with(spec: &Spec, mut fragment: impl FnMut(&str, bool) -> Option<String>) -> Option<String> {
    let mut out = String::new();
    for piece in parse_format(&spec.display) {
        match piece {
            Fragment::Literal(text) => out.push_str(&text),
            Fragment::Expr { expr, nq } => out.push_str(&fragment(expr.trim(), nq)?),
        }
    }
    Some(out)
}

/// Whether a type's display should be skipped: it is already being rendered further up, or
/// displays have composed as deep as they may.
pub fn re_entered(key: (usize, u32), stack: &[(usize, u32)]) -> bool {
    stack.len() >= MAX_DEPTH || stack.contains(&key)
}

// ------------------------------------------------------------------ fragments

enum Fragment {
    Literal(String),
    Expr { expr: String, nq: bool },
}

/// Split a display string into literal text and `{expression[,specifier]}` fragments.
/// `\{`, `\}` and `\\` are literals; an unterminated `{` is literal text, which is what a
/// hand-written format string that meant a brace looks like.
fn parse_format(s: &str) -> Vec<Fragment> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut literal = String::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\\' if i + 1 < chars.len() && matches!(chars[i + 1], '{' | '}' | '\\') => {
                literal.push(chars[i + 1]);
                i += 2;
            }
            '{' => match chars[i + 1..].iter().position(|c| *c == '}') {
                Some(end) => {
                    let inner: String = chars[i + 1..i + 1 + end].iter().collect();
                    if !literal.is_empty() {
                        out.push(Fragment::Literal(std::mem::take(&mut literal)));
                    }
                    let (expr, nq) = split_specifier(&inner);
                    out.push(Fragment::Expr { expr, nq });
                    i += end + 2;
                }
                None => {
                    literal.push('{');
                    i += 1;
                }
            },
            c => {
                literal.push(c);
                i += 1;
            }
        }
    }
    if !literal.is_empty() {
        out.push(Fragment::Literal(literal));
    }
    out
}

/// `expr,nq` → (`expr`, true). Only a trailing all-letters word is a specifier, so the
/// comma in `grid[1, 2]` stays part of the expression. Specifiers other than `nq` are
/// dropped: they are formatting hints (`h`, `d`, `ac`) this engine does not act on, and
/// dropping one renders the value rather than failing the display.
fn split_specifier(inner: &str) -> (String, bool) {
    // A specifier is one of Visual Studio's, after the last comma, spaces allowed around it
    // (`{GetDisplayType(), nq}` is how the framework writes one; until 2026-10-24 the space
    // kept it from being split off and the display was abandoned).
    const KNOWN: &[&str] = &["nq", "raw", "h", "d", "nse", "ac", "results", "hidden", "x"];
    match inner.rsplit_once(',') {
        Some((expr, spec)) if KNOWN.iter().any(|k| spec.trim().eq_ignore_ascii_case(k)) => {
            (expr.trim().to_string(), spec.trim().eq_ignore_ascii_case("nq"))
        }
        _ => (inner.trim().to_string(), false),
    }
}

/// One fragment, rendered. `Unsupported` from here is the caller's signal to abandon the
/// display.
fn fragment_text(
    root: &ComPtr<ICorDebugValue>,
    expr: &str,
    nq: bool,
    modules: &Modules,
    frame: Option<&ComPtr<ICorDebugFrame>>,
    stack: &mut Vec<(usize, u32)>,
) -> Result<String> {
    let value = match fragment_value(root, expr, modules, frame)? {
        Fragmented::Live(value) => value,
        // A value the interpreted member computed: its own rendering, or under `,nq` a
        // string's text.
        Fragmented::Computed { value, text } => return Ok(if nq { text.unwrap_or(value) } else { value }),
    };
    if nq {
        if let Ok(Some(text)) = values::string_text(&value) {
            return Ok(text);
        }
    }
    Ok(values::describe_nested(&value, modules, frame, stack)?.value)
}

/// What a fragment's path came to: a value the program holds, or one an interpreted member
/// computed (a string it concatenated, a number).
enum Fragmented {
    Live(ComPtr<ICorDebugValue>),
    Computed { value: String, text: Option<String> },
}

/// A member path (`Amount`, `Next._name`, `this.Tag`) against the value the display is on.
/// Anything else — an index, an operator, a call with arguments — is an expression
/// ([`expression_value`]).
///
/// **A member with a body** -- a property whose getter is code, a parameterless method
/// spelt `Name()` -- is step 4 of section 8 question 10 (`render.rs`): under a mode other
/// than `never` it is *interpreted*, as a property row's getter is, and a call is made only
/// where that refuses (`always`; under `onRequest` the row is offered, `values::variable`).
/// Under `never`, and wherever it cannot be answered for a reason of this evaluator's, the
/// whole display falls back as before. A getter that throws is the program's answer and
/// takes the fragment's place; a call proved to write is refused there by name.
fn fragment_value(
    root: &ComPtr<ICorDebugValue>,
    expr: &str,
    modules: &Modules,
    frame: Option<&ComPtr<ICorDebugFrame>>,
) -> Result<Fragmented> {
    let expr = expr.trim();
    if expr.is_empty() {
        return Err(unsupported(expr));
    }
    if !is_member_path(expr) {
        return expression_value(root, expr, modules, frame);
    }
    let segments: Vec<&str> = expr.split('.').map(str::trim).collect();
    let mut current = root.clone();
    for (i, segment) in segments.iter().enumerate() {
        if i == 0 && *segment == "this" {
            continue;
        }
        let (name, call) = match segment.strip_suffix("()") {
            Some(name) => (name.trim(), true),
            None => (*segment, false),
        };
        if !is_identifier(name) {
            return Err(unsupported(expr));
        }
        if !call {
            match values::member(&current, name, modules, frame) {
                Ok(v) => {
                    current = v;
                    continue;
                }
                // A property or a method of that name exists, so this needs its code run
                // rather than being a name the program does not have.
                Err(e @ (Error::Message(_) | Error::Thrown(_))) if values::has_accessor_named(&current, name, modules) => {
                    if !crate::funceval::rendering() {
                        return Err(Error::Unsupported(e.to_string()));
                    }
                }
                Err(e) => return Err(e),
            }
        } else if !crate::funceval::rendering() {
            return Err(unsupported(expr));
        }
        let read = crate::funceval::rendering_code(|| crate::eval::getter::display_member(&current, name, call, modules, frame));
        let last = i + 1 == segments.len();
        match read {
            Some(Ok(Got::Live(v))) => current = v,
            Some(Ok(Got::Computed { value, text, .. })) if last => return Ok(Fragmented::Computed { value, text }),
            // A computed value with more of the path after it (`{Full.Length}`): the path
            // is an expression, and the evaluator reads on from a computed value
            // (`after_computed`); until 2026-10-24 the display was abandoned here.
            Some(Ok(Got::Computed { .. })) => return expression_value(root, expr, modules, frame),
            // The program's own answer: the member threw. Told by the error's kind, not by
            // its sentence.
            Some(Err(e @ Error::Thrown(_))) => return Err(e),
            Some(Err(e)) => return Err(Error::Unsupported(e.to_string())),
            // No parameterless member of that name: as before, not this evaluator's to
            // render (a property that takes arguments, an overload set).
            None => return Err(unsupported(expr)),
        }
    }
    Ok(Fragmented::Live(current))
}

/// Whether a fragment is a member path [`fragment_value`] walks itself: `this` first or not,
/// then names, each a field, a property or a parameterless `Name()`.
fn is_member_path(expr: &str) -> bool {
    expr.split('.').map(str::trim).enumerate().all(|(i, segment)| {
        (i == 0 && segment == "this") || is_identifier(segment.strip_suffix("()").map_or(segment, str::trim))
    })
}

/// A fragment that is not a member path, evaluated as a C# expression with the value as
/// `this` (`frames::TypeScope`): `{Items[0]}`, `{Count + 1}`, `{A == B}`, `{Format(2)}`.
///
/// The rules are step 4's, as the member path keeps them (EVALUATOR.md section 8 question
/// 10): under `never` nothing runs and the whole display falls back, as it did before this
/// was built; otherwise the evaluation runs as presentation code (`funceval::rendering_code`),
/// interpreted first, a call it cannot make recorded for the listing's replay -- made there
/// under `always`, the row offered by name under `onRequest` (`values::variable`), a call
/// that writes saying so. What it answers is the fragment: a value the program holds is
/// rendered as any is (its own display composing), a computed one by its text. **The
/// program's answer** -- a member or a call threw, a null on the way -- takes the
/// fragment's place as `<error: ...>`; anything else it refuses is this evaluator's limit,
/// and abandons the display as an unevaluated member path does.
fn expression_value(
    root: &ComPtr<ICorDebugValue>,
    expr: &str,
    modules: &Modules,
    frame: Option<&ComPtr<ICorDebugFrame>>,
) -> Result<Fragmented> {
    if !crate::funceval::rendering() {
        return Err(unsupported(expr));
    }
    let Some(scope) = frame.and_then(|f| crate::frames::FrameInfo::type_scope(f, root, modules)) else {
        return Err(unsupported(expr));
    };
    match crate::funceval::rendering_code(|| crate::eval::evaluate(expr, &scope, modules)) {
        Ok(value) => Ok(Fragmented::Live(value)),
        Err(Error::Synthetic { value, type_name }) => {
            let text = if type_name == "string" { crate::eval::string_literal(&value) } else { None };
            Ok(Fragmented::Computed { value, text })
        }
        // A throw is typed (`Error::Thrown`, section 8 question 4): the program's answer.
        Err(e @ Error::Thrown(_)) => Err(e),
        Err(Error::Message(sentence)) if programs_answer(&sentence) => Err(Error::Message(sentence)),
        Err(e) => Err(Error::Unsupported(e.to_string())),
    }
}

/// Whether an evaluation's refusal is the program's own answer, which a fragment shows: a
/// getter, a method or a call threw, or a null was met on the way. The member path's rule.
fn programs_answer(sentence: &str) -> bool {
    sentence == values::NULL_REFERENCE
        || ["the getter threw ", "the method threw ", "the call threw "].iter().any(|threw| sentence.contains(threw))
}

fn unsupported(expr: &str) -> Error {
    Error::Unsupported(format!(
        "'{expr}' in a DebuggerDisplay is not evaluated: Phase 2 renders member paths, and calls, indexers \
         and operators are Phase 3"
    ))
}

fn is_identifier(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_alphabetic() || c == '_') && chars.all(|c| c.is_alphanumeric() || c == '_')
}

// ----------------------------------------------------------------- the blob

/// A custom attribute blob (ECMA-335 II.23.3) for `DebuggerDisplayAttribute`: the prolog,
/// one string constructor argument, then the named arguments, of which `Type` is read.
///
/// `Name` is parsed and dropped. It names the *name* column, and a local's name is the
/// name the source gave it and the name a client sends back in `setVariable`; renaming it
/// from an attribute on the value's type would break that round trip for a presentation
/// nicety. sharpdbg folds `Name` into the value instead (`renamed = 11`), which loses the
/// value; neither is a reading this engine follows.
fn parse_blob(blob: &[u8]) -> Option<Spec> {
    let mut r = Blob { data: blob, pos: 0 };
    if r.u16()? != 0x0001 {
        return None;
    }
    let display = r.string()?.unwrap_or_default();
    let mut spec = Spec { display, type_name: None };
    let named = r.u16().unwrap_or(0);
    for _ in 0..named {
        // field-or-property, then the element type; both string here, and anything else
        // is a shape this attribute does not have.
        if !matches!(r.u8()?, 0x53 | 0x54) || r.u8()? != 0x0e {
            break;
        }
        let name = r.string()??;
        let value = r.string()?;
        if name == "Type" {
            spec.type_name = value.filter(|t| !t.is_empty());
        }
    }
    Some(spec)
}

struct Blob<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Blob<'_> {
    fn u8(&mut self) -> Option<u8> {
        let b = *self.data.get(self.pos)?;
        self.pos += 1;
        Some(b)
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes([self.u8()?, self.u8()?]))
    }

    fn compressed(&mut self) -> Option<u32> {
        let b0 = self.u8()? as u32;
        if b0 & 0x80 == 0 {
            Some(b0)
        } else if b0 & 0xC0 == 0x80 {
            Some(((b0 & 0x3F) << 8) | self.u8()? as u32)
        } else {
            let (b1, b2, b3) = (self.u8()? as u32, self.u8()? as u32, self.u8()? as u32);
            Some(((b0 & 0x1F) << 24) | (b1 << 16) | (b2 << 8) | b3)
        }
    }

    /// A SerString: `0xFF` is null, otherwise a compressed length and that many UTF-8 bytes.
    fn string(&mut self) -> Option<Option<String>> {
        if *self.data.get(self.pos)? == 0xFF {
            self.pos += 1;
            return Some(None);
        }
        let len = self.compressed()? as usize;
        let bytes = self.data.get(self.pos..self.pos + len)?;
        self.pos += len;
        Some(Some(String::from_utf8_lossy(bytes).into_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fragments(s: &str) -> Vec<String> {
        parse_format(s)
            .into_iter()
            .map(|f| match f {
                Fragment::Literal(t) => format!("lit:{t}"),
                Fragment::Expr { expr, nq } => format!("expr:{expr}{}", if nq { ",nq" } else { "" }),
            })
            .collect()
    }

    #[test]
    fn a_specifier_is_split_off_with_or_without_a_space() {
        assert_eq!(split_specifier("Name,nq"), ("Name".to_string(), true));
        assert_eq!(split_specifier("GetDisplayType(), nq"), ("GetDisplayType()".to_string(), true));
        assert_eq!(split_specifier("Count, raw"), ("Count".to_string(), false));
        assert_eq!(split_specifier("Max(a, b)"), ("Max(a, b)".to_string(), false));
        assert_eq!(split_specifier("Pick(a, b)"), ("Pick(a, b)".to_string(), false));
    }

    #[test]
    fn splits_literals_and_fragments() {
        assert_eq!(fragments("{Amount} {Currency,nq}"), ["expr:Amount", "lit: ", "expr:Currency,nq"]);
        assert_eq!(fragments("literal, no fragments"), ["lit:literal, no fragments"]);
        assert_eq!(fragments(""), Vec::<String>::new());
    }

    #[test]
    fn backslash_escapes_a_brace() {
        assert_eq!(fragments(r"\{{Value}\}"), ["lit:{", "expr:Value", "lit:}"]);
        assert_eq!(fragments(r"a\\b"), [r"lit:a\b"]);
    }

    #[test]
    fn an_unterminated_brace_is_literal_text() {
        assert_eq!(fragments("{Value"), ["lit:{Value"]);
    }

    #[test]
    fn only_a_trailing_word_is_a_specifier() {
        assert_eq!(split_specifier("grid[1, 2]"), ("grid[1, 2]".into(), false));
        assert_eq!(split_specifier("Value,h"), ("Value".into(), false));
        assert_eq!(split_specifier("Value,NQ"), ("Value".into(), true));
    }

    #[test]
    fn a_member_path_is_walked_and_anything_else_is_an_expression() {
        for path in ["Amount", "Next._name", "this.Tag", "this", "Describe()", "Inner.Sum", "ToString()"] {
            assert!(is_member_path(path), "{path}");
        }
        for expr in ["Items[0]", "Count + 1", "A == B", "Format(2)", "Name.Substring(1)", "-Amount", "a?.b", "(Amount)"] {
            assert!(!is_member_path(expr), "{expr}");
        }
    }

    #[test]
    fn only_a_throw_or_a_null_is_the_programs_answer() {
        assert!(programs_answer(values::NULL_REFERENCE));
        assert!(programs_answer("'Format(0)' is not evaluated: the call threw System.ArgumentException"));
        assert!(programs_answer("'Ns.T.P' is not evaluated: the getter threw System.InvalidOperationException"));
        assert!(!programs_answer("The name 'x' does not exist in the current context"));
        assert!(!programs_answer("'Count' is not evaluated: the getter ran out of steps"));
    }

    #[test]
    fn reads_the_display_string_and_type_from_a_blob() {
        // 0x0001, "{V}", 1 named arg: property, string, "Type", "Retyped"
        let mut blob = vec![0x01, 0x00, 3, b'{', b'V', b'}', 0x01, 0x00, 0x54, 0x0e, 4];
        blob.extend_from_slice(b"Type");
        blob.push(7);
        blob.extend_from_slice(b"Retyped");
        let spec = parse_blob(&blob).unwrap();
        assert_eq!(spec.display, "{V}");
        assert_eq!(spec.type_name.as_deref(), Some("Retyped"));
    }

    #[test]
    fn a_name_argument_is_read_past_and_dropped() {
        let mut blob = vec![0x01, 0x00, 3, b'{', b'V', b'}', 0x01, 0x00, 0x54, 0x0e, 4];
        blob.extend_from_slice(b"Name");
        blob.push(2);
        blob.extend_from_slice(b"nm");
        let spec = parse_blob(&blob).unwrap();
        assert_eq!(spec.display, "{V}");
        assert!(spec.type_name.is_none());
    }
}
