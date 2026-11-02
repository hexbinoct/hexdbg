//! The expression evaluator's front door: the Phase 1 chain walk, and behind it the
//! primitive evaluation Phase 3's M1 added.
//!
//! **The order matters and is the whole of why nothing a client already sees changes.**
//! A chain — `a`, `this.b.c`, `g[1, 2]`, `array.Length` — is walked exactly as it always
//! was, and comes back as a live `ICorDebugValue` that the session can expand. Only when
//! the chain walk refuses does [`fold`](fold::fold) get a turn, and it answers the things
//! Phase 1 refused on their *shape*: `true && false`, `"test" + ""`, `sizeof(int)`,
//! `+10.5m`, `-intUnary`. Reversing the two would turn every `int` local into a synthetic
//! and lose its expansion, which is a large change dressed as a small one.
//!
//! What is still refused is refused with a message that says so, because `error: 0xADDR`
//! is the failure `difftest/README.md` records as the worst one a debugger can hand an
//! agent.
//!
//! **Since M1 the parsing is `csharp-expr`'s**, the same parser breakpoint conditions use
//! and the one Phase 3 is being built on; a hand-written tokenizer that understood five
//! token kinds used to live here. Parsing and evaluating are now visibly different
//! questions, which is the point: the parser accepts the whole C# expression grammar, and
//! what it hands back that is not a chain of member accesses and integer indexes is
//! refused here, by name, as unfinished evaluator work rather than as a syntax error.

pub mod binder;
pub mod conversion;
pub mod decimal;
pub mod fold;
pub mod getter;
pub mod instantiate;
pub mod intrinsic;
pub mod memory;
pub mod names;
pub mod patterns;
pub mod primitive;

use csharp_expr::ast::{Expr, ExprKind, Literal};
use csharp_expr::parse;
use icordebug::*;

use fold::{FoldError, FoldResult, Leaves};
use primitive::{CsType, CsValue, Operand};

use crate::frames::{self, FrameInfo};
use crate::module::Modules;
use crate::values;
use crate::values::{Resolved, UninitialisedStatic};
use crate::{Error, Result};

/// One link of the chain Phase 1 can walk.
#[derive(Debug, Clone, PartialEq)]
enum Step {
    Member(String),
    /// `a[0]`, `g[1, 2]` — integer literals only. An identifier index needs the evaluator
    /// to evaluate it, which is Phase 3.
    Index(Vec<u32>),
}

/// The Phase 1 subset, pulled out of a parsed expression: an identifier at the root and a
/// chain of member accesses and integer indexes hanging off it.
///
/// Everything else the grammar can express — an operator, a call, a cast, a null-conditional
/// access, a generic name — is refused here rather than half-evaluated, with the message
/// Phase 1 has always given. The parser understands all of it; the *evaluator* is what has
/// not caught up, and saying which is the difference between a refusal and a bug.
fn phase1_chain(expr: &Expr, text: &str) -> Result<(String, Vec<Step>)> {
    let mut steps = Vec::new();
    let root = walk(expr, text, &mut steps)?;
    steps.reverse();
    Ok((root, steps))
}

/// Walks from the outside in, so the steps come out in reverse and are flipped above.
fn walk(expr: &Expr, text: &str, steps: &mut Vec<Step>) -> Result<String> {
    match &expr.kind {
        ExprKind::Ident { name, type_args } if type_args.is_empty() => Ok(name.clone()),
        // `this` is a keyword to the parser and a local to the engine: `frames::locals`
        // presents it by name, which is what makes `this.field` work here. The corpus asks
        // for `this` and `this.int_i`, so this arm is load-bearing rather than tidy.
        ExprKind::This => Ok("this".to_string()),
        // `$exception`, `$returnValue`: the debugger's own variables, which `frames::locals`
        // lists by name ahead of the program's (`FrameInfo::pseudo`), so they resolve and
        // walk (`$exception.Message`, `$returnValue.Length`) exactly as a local does.
        ExprKind::PseudoVar(name) => Ok(name.clone()),
        // `int.MaxValue`, `string.Empty`: a predefined type keyword names a framework type,
        // which this walk cannot reach -- it resolves a dotted static in the frame's own
        // module only. The binder resolves it (`Root::Keyword`), the same way it resolves
        // `string.IsNullOrEmpty(s)`, so a field and a method of `string` cannot disagree
        // about whether `string` exists. Until 2026-10-04 this arm took the keyword as a
        // plain name and answered "The name 'int' does not exist in the current context";
        // no scenario asks one, so no recorded row moves.
        ExprKind::PredefinedType(_) => Err(unsupported(text)),
        ExprKind::Member { receiver, name, type_args, null_conditional: false }
            if type_args.is_empty() =>
        {
            steps.push(Step::Member(name.clone()));
            walk(receiver, text, steps)
        }
        ExprKind::Index { receiver, args, null_conditional: false } if !args.is_empty() => {
            let mut indices = Vec::with_capacity(args.len());
            for arg in args {
                indices.push(index_literal(arg, text)?);
            }
            steps.push(Step::Index(indices));
            walk(receiver, text, steps)
        }
        _ => Err(unsupported(text)),
    }
}

fn index_literal(arg: &Expr, text: &str) -> Result<u32> {
    let ExprKind::Literal(Literal::Int { value, .. }) = &arg.kind else {
        return Err(unsupported(text));
    };
    u32::try_from(*value).map_err(|_| {
        let written = arg.span.slice(text).unwrap_or_default();
        Error::Message(format!("'{written}' is not a valid index"))
    })
}

/// The refusal for a result that is an object the interpreter built (`EVALUATOR.md` §8
/// question 8, stage 1). One sentence for both callers, the binder and the getter, because
/// difftest fingerprints on the text and two spellings of one rule would be two classes.
///
/// It names the type, which is the one thing the reader can use: that the expression would
/// have produced a `List<int>` is true and useful, and showing that `List<int>`'s fields
/// would be showing state the program never wrote.
/// An interpretation that threw (`cil::ExecError::Thrown`), as the engine carries a throw:
/// typed, so the surface chooses the shape (`EVALUATOR.md` section 8 question 4), with
/// `sentence` as its text wherever an error is rendered inline. The exception object is the
/// program's where the program raised it -- a call made in the program threw, and the
/// interpreter threw it on at the call -- and absent where the interpreter raised it itself.
/// A throw whose type cannot be named at all stays a refusal: "threw an exception of type
/// ''" would answer nothing.
///
/// An exception the interpretation threw itself is made in the program where a call into it
/// is allowed (the user's decision (g) of 2026-10-31,
/// `DebuggeeMemory::exception_in_program`), so the answer opens to it as to the program's own.
pub(super) fn interpreter_threw(
    memory: &mut memory::DebuggeeMemory<'_>,
    interpreter: &cil::Interpreter,
    exception: cil::Ref,
    type_name: Option<String>,
    sentence: String,
    modules: &Modules,
) -> Error {
    let live = memory.value_of(exception).cloned();
    let type_name = type_name.or_else(|| live.as_ref().and_then(|v| values::describe(v, modules, None).ok()).map(|d| d.type_name));
    match type_name {
        Some(type_name) => {
            let live = live.or_else(|| memory.exception_in_program(interpreter, &type_name));
            Error::thrown(type_name, sentence, live)
        }
        None => Error::Message(sentence),
    }
}

pub(super) fn built_result(memory: &mut memory::DebuggeeMemory<'_>, ty: cil::memory::TypeId) -> String {
    use cil::Memory;
    built_sentence(&memory.describe_type(ty))
}

/// [`built_result`]'s sentence for a type already named: the chain walk names the type when
/// the object is built and refuses only if the chain ends at it (`binder::Carried::Built`).
pub(super) fn built_sentence(name: &str) -> String {
    format!(
        "its result is a new '{name}' that this evaluation built and the program does not have, \
         and an object like that is not shown"
    )
}

fn unsupported(expr: &str) -> Error {
    Error::Unsupported(format!(
        "'{expr}' is not evaluated: Phase 1 supports identifiers, field access (a.b.c), array Length and \
         indexing by integers (a[0], g[1, 2]); properties, method calls, operators and literals are Phase 3"
    ))
}

/// Evaluate `expr` in the frame. The result is a live value handle, stop-scoped like every
/// other.
pub fn evaluate(expr: &str, frame: &FrameInfo, modules: &Modules) -> Result<ComPtr<ICorDebugValue>> {
    Ok(evaluate_reported(expr, frame, modules)?.value)
}

/// An evaluated value and what the engine can say about it beyond its rendering.
///
/// `EVALUATOR.md` section 8 question 3 promised this shape and the code never had it: DAP's
/// `evaluate` response has nowhere to put "this may be an unrun type initializer", so it
/// rides here, where Phase 4's agent surface can read it.
pub struct Evaluated {
    pub value: ComPtr<ICorDebugValue>,
    pub may_be_uninitialised: Option<UninitialisedStatic>,
}

/// [`evaluate`], keeping the origin note the chain walk works out.
pub fn evaluate_reported(expr: &str, frame: &FrameInfo, modules: &Modules) -> Result<Evaluated> {
    // A parse failure and an expression outside the evaluator get the same answer,
    // deliberately: both mean "not evaluated", and the parser's own diagnostic ("expected
    // an expression, found ')'") would be a worse thing to tell a user than the sentence
    // that says what this evaluator does support.
    let parsed = parse(expr);
    let (Some(tree), true) = (parsed.expr.as_ref(), parsed.diagnostics.is_empty()) else {
        return Err(unsupported(expr));
    };
    // A lambda on its own is refused for what it is, not for what the evaluator does not
    // support: C# gives a lambda no type and no value until it has a target to convert to,
    // so `x => x` is not an expression any debugger can show. netcoredbg answers it by
    // leaking a .NET exception type name and sharpdbg says the delegate type could not be
    // inferred; this says what the language says.
    if matches!(tree.kind, ExprKind::Lambda { .. }) {
        return Err(Error::Message(format!("'{expr}' is not evaluated: {}", binder::LAMBDA_IS_NOT_A_VALUE)));
    }
    // Only a chain can have an origin: a call's result was computed, whatever it was
    // computed from.
    if phase1_chain(tree, expr).is_ok() {
        let (value, may_be_uninitialised) = evaluate_chain_reporting(tree, expr, frame, modules)?;
        return Ok(Evaluated { value, may_be_uninitialised });
    }
    // `expr` is quoted back verbatim, trailing space and all. A span would trim it, and
    // `dictmims[myInts[4]].s ` — with the space — is a real corpus entry whose recorded
    // refusal quotes what the user typed. Cost one re-triage to learn.
    Ok(Evaluated { value: evaluate_in(tree, expr, expr, frame, modules)?, may_be_uninitialised: None })
}

/// Evaluate `expr` as the *target of a write*: a field, a local, an element -- never a
/// value a getter handed back.
///
/// `evaluate` answers `linked.First` by running the getter and returning the live `head`
/// field it read, which is exactly right for a read and exactly wrong for a write:
/// assigning through that value would change `head` under `First`'s name. So a member at
/// the end of the expression is resolved as a field only, and a property there is refused
/// by what it is -- not assignable without a setter, a func-eval with one.
pub fn evaluate_target(expr: &str, frame: &FrameInfo, modules: &Modules) -> Result<ComPtr<ICorDebugValue>> {
    let parsed = parse(expr);
    if let (Some(tree), true) = (parsed.expr.as_ref(), parsed.diagnostics.is_empty()) {
        if let ExprKind::Member { receiver, name, type_args, null_conditional: false } = &tree.kind {
            if type_args.is_empty() {
                if let Ok(parent) = evaluate_tree(receiver, expr, frame, modules) {
                    return field_target(&parent, name, expr, modules, Some(&frame.frame));
                }
            }
        }
    }
    evaluate(expr, frame, modules)
}

/// The static type of `expr` in C#'s spelling, worked out from declarations without
/// evaluating it (`binder::static_type_name`), for a throw's `type`: Visual Studio reads one
/// as `declared {thrown}` (`EVALUATOR.md` section 8 question 4, decided 2026-10-31). `None`
/// where the declarations do not say it.
pub fn static_type_name(expr: &str, frame: &FrameInfo, modules: &Modules) -> Option<String> {
    let parsed = parse(expr);
    let (Some(tree), true) = (parsed.expr.as_ref(), parsed.diagnostics.is_empty()) else { return None };
    binder::static_type_name(tree, expr, frame, modules)
}

/// The property a `setExpression` assigns through its setter (section 8 question 10, step
/// 5): `obj.Name`, `Type.Name`, or a bare `Name` of `this` or of the frame's own type --
/// where no local or field of that name answers first. `None` for anything else, which is
/// then a write target as before ([`evaluate_target`]). Only consulted in a mode that makes
/// calls; under `never` the refusal is the old sentence, word for word.
pub fn setter_target(expr: &str, frame: &FrameInfo, modules: &Modules) -> Result<Option<getter::Setter>> {
    let parsed = parse(expr);
    let (Some(tree), true) = (parsed.expr.as_ref(), parsed.diagnostics.is_empty()) else { return Ok(None) };
    match &tree.kind {
        ExprKind::Member { receiver, name, type_args, null_conditional: false } if type_args.is_empty() => {
            if let Ok(parent) = evaluate_tree(receiver, expr, frame, modules) {
                return getter::setter_of(&parent, name, modules, Some(&frame.frame));
            }
            // `Type.Name`: the receiver names a type, not a value.
            let Some(mut chain) = dotted_names(receiver) else { return Ok(None) };
            chain.push(name.clone());
            match type_prefix(&chain, frame, modules)? {
                TypePrefix::Found { module, td, next } if next + 1 == chain.len() => getter::static_setter(module, td, name, modules),
                _ => Ok(None),
            }
        }
        ExprKind::Ident { name, type_args } if type_args.is_empty() => {
            let locals = frames::locals(frame, modules)?;
            if locals.iter().any(|(n, _)| n == name) {
                return Ok(None);
            }
            if let Some((_, this)) = locals.iter().find(|(n, _)| n == "this") {
                if let Some(setter) = getter::setter_of(this, name, modules, Some(&frame.frame))? {
                    return Ok(Some(setter));
                }
            }
            let (Some(module_idx), Some(function)) = (frame.module, &frame.function) else { return Ok(None) };
            let class = com_get!(function, GetClass => ICorDebugClass)?;
            if values::static_of_class(&class, name, modules, Some(&frame.frame)).ok().flatten().is_some() {
                return Ok(None);
            }
            let (_, td) = modules.for_class(&class)?;
            getter::static_setter(module_idx, td, name, modules)
        }
        _ => Ok(None),
    }
}

/// The text of a C# string literal (`"a\tb"`, `@"c:\x"`), escapes decoded; `None` for
/// anything else. What an assignment of one stores is a new string in the program (step 5).
pub fn string_literal(text: &str) -> Option<String> {
    let parsed = parse(text.trim());
    match (parsed.expr.as_ref().map(|e| &e.kind), parsed.diagnostics.is_empty()) {
        (Some(ExprKind::Literal(Literal::String(s))), true) => Some(s.clone()),
        _ => None,
    }
}

/// A whole expression that is one simple assignment, `target = value`, as the target's text
/// and the value's: what `enableDebugConsoleAssignment` (2026-11-01, question 9) routes from
/// the Debug Console to `setExpression`'s path. `None` for anything else -- a compound
/// assignment (`x += 1`), a chain (`a = b = 5`), an assignment inside a larger expression
/// (`(x = 5) + 1`, a lambda's body), and text that does not parse -- which is evaluated as
/// before.
pub fn top_level_assignment(text: &str) -> Option<(String, String)> {
    let parsed = parse(text);
    let (Some(tree), true) = (parsed.expr.as_ref(), parsed.diagnostics.is_empty()) else { return None };
    let ExprKind::Assign { target, op: None, value } = &tree.kind else { return None };
    if matches!(value.kind, ExprKind::Assign { .. }) {
        return None;
    }
    let slice = |e: &Expr| text.get(e.span.start as usize..e.span.end as usize).map(|s| s.trim().to_string());
    let (target, value) = (slice(target)?, slice(value)?);
    (!target.is_empty() && !value.is_empty()).then_some((target, value))
}

/// `A.B.C` as its names, for an expression that is only identifiers and member accesses.
fn dotted_names(expr: &Expr) -> Option<Vec<String>> {
    match &expr.kind {
        ExprKind::Ident { name, type_args } if type_args.is_empty() => Some(vec![name.clone()]),
        ExprKind::Member { receiver, name, type_args, null_conditional: false } if type_args.is_empty() => {
            let mut names = dotted_names(receiver)?;
            names.push(name.clone());
            Some(names)
        }
        _ => None,
    }
}

/// A member of `parent` as a write target: the field, or a refusal that names the property.
/// `quoted` is what the refusal calls it -- the whole expression from a `setExpression`,
/// the row's name from a `setVariable`.
pub fn field_target(
    parent: &ComPtr<ICorDebugValue>,
    name: &str,
    quoted: &str,
    modules: &Modules,
    frame: Option<&ComPtr<ICorDebugFrame>>,
) -> Result<ComPtr<ICorDebugValue>> {
    match values::member(parent, name, modules, frame) {
        Ok(v) => Ok(v),
        Err(no_field) => match getter::property_kind(parent, name, modules) {
            Some(true) => Err(Error::Unsupported(format!(
                "'{quoted}' is a property, and assigning to it runs its setter, which is a func-eval"
            ))),
            Some(false) => Err(Error::Message(format!("'{quoted}' is not assignable"))),
            None => Err(no_field),
        },
    }
}

/// The same, for a caller that has already parsed.
///
/// `source` is the text the *whole* tree was parsed from, not `tree`'s own slice: every
/// span in the subtree indexes into it, and a message that quotes an operand gets that
/// operand by slicing rather than by being handed a separate string that might not line up.
///
/// This exists because `condition.rs` had no way to hand a subtree over and was slicing
/// each operand back out to source so `evaluate` could parse it again — one extra parse per
/// operand per hit of a conditional breakpoint, in a loop, on the controller thread. The
/// binder will want the same entry point at M2 for its own reasons.
pub fn evaluate_tree(
    tree: &Expr,
    source: &str,
    frame: &FrameInfo,
    modules: &Modules,
) -> Result<ComPtr<ICorDebugValue>> {
    let quoted = tree.span.slice(source).unwrap_or(source);
    evaluate_in(tree, source, quoted, frame, modules)
}

/// `source` is what every span in `tree` indexes into; `quoted` is what a refusal names.
/// They are the same string for a whole expression and differ for a subtree of one.
fn evaluate_in(
    tree: &Expr,
    source: &str,
    quoted: &str,
    frame: &FrameInfo,
    modules: &Modules,
) -> Result<ComPtr<ICorDebugValue>> {
    // The chain first, so a live value stays a live value.
    //
    // **Whether to fall through to the fold is decided by shape, never by the error.** A
    // chain that is well formed and fails for its own reason — "The name 'x' does not
    // exist in the current context", "'T.P' is not evaluated: it is a property or method"
    // — must report *that*, and those are `Error::Unsupported` too. Falling through on the
    // error kind would quietly replace every one of them with the generic Phase 1
    // sentence, which is a large change to recorded behaviour disguised as a small one.
    if phase1_chain(tree, source).is_ok() {
        return evaluate_chain(tree, source, frame, modules);
    }

    // An expression with a pattern in it is checked as C# checks the variables its patterns
    // declare, and holds their scope open while it is evaluated (2026-10-25); a `switch` that
    // is the whole expression answers its chosen arm, which may be a live value.
    let _patterns = patterns::prepare(tree, source, frame, modules)?;
    if let Some(answer) = patterns::root(tree, source, frame, modules) {
        return answer;
    }

    // Not a chain. A call next, because M3's binder answers shapes the fold cannot see
    // into at all -- and before the fold, because `mcTest3.Calc2(1, 2, 3)` has no primitive
    // reading and `fold` would refuse it with a sentence about operators.
    if let Some(result) = binder::evaluate(tree, source, frame, modules) {
        return result;
    }

    // A primitive expression, or nothing this evaluator can do.
    let mut leaves = DebuggeeLeaves { text: source, frame, modules };
    match fold::fold(tree, &mut leaves) {
        Ok(operand) => Err(folded(&operand)),
        Err(FoldError::Prim(error)) => Err(error.into()),
        Err(FoldError::Leaf(message)) => Err(Error::Message(message)),
        Err(FoldError::Thrown(thrown)) => Err(Error::Thrown(thrown)),
        // `(a, b) == (c, d)`: tuple equality (C# §12.12.11) compares element by element, which
        // is not built; refused by name rather than as a missing operator (2026-10-24).
        Err(FoldError::NotPrimitive) if is_tuple_equality(tree) => Err(Error::Unsupported(format!(
            "'{quoted}' is not evaluated: tuple equality compares the tuples element by element, and that is not built here"
        ))),
        // `default(S).field`: a member of the zeroed copy, read through it as a member of any
        // copy is; a member of a null is the program's NullReferenceException (2026-10-24).
        Err(FoldError::NotPrimitive) if default_rooted(tree).is_some() => {
            let (ty, steps) = default_rooted(tree).expect("checked just above");
            match names::default_of_type(ty, quoted, frame, modules) {
                Error::Synthetic { value, .. } if value == "null" => Err(Error::null_reference()),
                computed => after_computed(computed, steps, quoted, frame, modules),
            }
        }
        // `default(T)` of a type that is not a C# primitive: a null of it, or a zeroed copy of a
        // struct (2026-10-24).
        Err(FoldError::NotPrimitive) if matches!(unparenthesised(tree).kind, ExprKind::Default(Some(_))) => {
            let ExprKind::Default(Some(ty)) = &unparenthesised(tree).kind else { unreachable!() };
            Err(names::default_of_type(ty, quoted, frame, modules))
        }
        // Not primitive: an operator over a value of the program's own class or struct is a
        // call to the operator it declares (C# §12.4.4), and the binder makes it.
        Err(FoldError::NotPrimitive) => match binder::evaluate_operator(tree, source, frame, modules) {
            Some(result) => result,
            None => Err(unsupported(quoted)),
        },
    }
}

/// `x == y` or `x != y` with a tuple literal on either side.
fn is_tuple_equality(expr: &Expr) -> bool {
    use csharp_expr::ast::BinaryOp;
    match &unparenthesised(expr).kind {
        ExprKind::Binary { op: BinaryOp::Equal | BinaryOp::NotEqual, left, right } => {
            matches!(unparenthesised(left).kind, ExprKind::Tuple(_)) || matches!(unparenthesised(right).kind, ExprKind::Tuple(_))
        }
        _ => false,
    }
}

/// `default(T).a.b[0]`: the type and the member and literal-index steps after it, outermost
/// last; `None` for anything else, a bare `default(T)` included.
fn default_rooted(expr: &Expr) -> Option<(&csharp_expr::ast::TypeRef, Vec<Step>)> {
    let mut steps = Vec::new();
    let mut at = expr;
    loop {
        match &at.kind {
            ExprKind::Member { receiver, name, type_args, null_conditional: false } if type_args.is_empty() => {
                steps.push(Step::Member(name.clone()));
                at = receiver;
            }
            ExprKind::Index { receiver, args, null_conditional: false } if !args.is_empty() => {
                let mut indices = Vec::with_capacity(args.len());
                for arg in args {
                    let ExprKind::Literal(Literal::Int { value, .. }) = &arg.kind else { return None };
                    indices.push(u32::try_from(*value).ok()?);
                }
                steps.push(Step::Index(indices));
                at = receiver;
            }
            ExprKind::Paren(inner) => at = inner,
            ExprKind::Default(Some(ty)) if !steps.is_empty() => {
                steps.reverse();
                return Some((ty, steps));
            }
            _ => return None,
        }
    }
}

/// The expression inside any number of parentheses.
fn unparenthesised(expr: &Expr) -> &Expr {
    match &expr.kind {
        ExprKind::Paren(inner) => unparenthesised(inner),
        _ => expr,
    }
}

/// The Phase 1 chain walk, for a caller outside this module. The binder evaluates a call's
/// *arguments* through it, so `TestArrayArg(array1, 5)` passes the live `int[]` rather than
/// a rendering of one.
pub(super) fn evaluate_chain_public(
    tree: &Expr,
    expr: &str,
    frame: &FrameInfo,
    modules: &Modules,
) -> Result<ComPtr<ICorDebugValue>> {
    phase1_chain(tree, expr)?;
    evaluate_chain(tree, expr, frame, modules)
}

/// The Phase 1 chain walk, unchanged: an identifier at the root and member accesses and
/// integer indexes hanging off it.
fn evaluate_chain(tree: &Expr, expr: &str, frame: &FrameInfo, modules: &Modules) -> Result<ComPtr<ICorDebugValue>> {
    Ok(evaluate_chain_reporting(tree, expr, frame, modules)?.0)
}

/// The same walk, reporting what it knows about the value's *origin* as well as the value.
///
/// Only one origin is worth carrying so far: a static read that may be showing an unrun
/// type initializer (`EVALUATOR.md` section 8 question 3). It is worth carrying because
/// the value it describes is very often null, and `str[2]` on that null answers a bare
/// "Object reference not set to an instance of an object." which tells a reader nothing
/// about *why* the string is null. The note is dropped the moment a step replaces the
/// value: a field of an uninitialised static's object is a different value, and this
/// engine does not guess about it.
fn evaluate_chain_reporting(
    tree: &Expr,
    expr: &str,
    frame: &FrameInfo,
    modules: &Modules,
) -> Result<(ComPtr<ICorDebugValue>, Option<UninitialisedStatic>)> {
    let (name, mut steps) = phase1_chain(tree, expr)?;
    // Read once, for the interface check and the walk alike (2026-11-01: reading them twice
    // was a tenth of a millisecond of every chain's evaluate).
    let locals = frames::locals(frame, modules);
    // A member of a value whose static type is an interface declaring it is the interface's
    // (`iterator.Current` on an `IEnumerator`), which the binder binds (2026-10-25).
    if let Ok(locals) = &locals {
        if let Some(answer) = binder::through_interface(tree, expr, locals, frame, modules) {
            return answer.map(|value| (value, None));
        }
    }
    // `Count` that is no local and no field is `this.Count`, walked as that is: in a
    // display's scope, and in any frame with a `this` (2026-11-01).
    if let Some(this) = implicit_this(&name, locals.as_ref().ok().map(Vec::as_slice), frame, modules) {
        steps.insert(0, Step::Member(name));
        return walk_steps(this, steps, None, expr, frame, modules);
    }

    let locals = locals?;
    let mut skip = 0usize;
    let mut uninitialised: Option<UninitialisedStatic> = None;
    let current = match locals.iter().find(|(n, _)| *n == name) {
        Some((_, v)) => v.clone(),
        None => match resolve_bare_identifier(&name, &locals, frame, modules) {
            Ok(read) => {
                uninitialised = read.may_be_uninitialised;
                read.value
            }
            // A static property of the frame's class whose getter computed its value: the
            // answer when nothing follows, and what the rest is read from when something
            // does -- not a name that was not found.
            Err(computed @ (Error::Synthetic { .. } | Error::Copy(_))) => {
                if steps.is_empty() {
                    return Err(computed);
                }
                return Ok((after_computed(computed, steps, expr, frame, modules)?, None));
            }
            Err(not_found) => {
                // `Ns.Type.Nested.member`: the leading dotted chain names a type (by simple
                // name, relative to the frame's namespace, nested in the frame's class or
                // one enclosing it, or fully qualified) and the segment after it a static.
                let mut chain = vec![name.clone()];
                for step in &steps {
                    match step {
                        Step::Member(member) => chain.push(member.clone()),
                        Step::Index(_) => break,
                    }
                }
                if chain.len() < 2 {
                    return Err(not_found);
                }
                match type_static(&chain, expr, frame, modules)? {
                    Some((StaticRead::Live(read), used)) => {
                        // `used` chain segments were the type and its member; the rest are
                        // ordinary member accesses and are walked below.
                        skip = used - 1;
                        uninitialised = read.may_be_uninitialised;
                        read.value
                    }
                    // A constant is a value this process holds, not one in the debuggee:
                    // it is the answer when it ends the chain, and nothing can be walked
                    // off it when it does not.
                    Some((StaticRead::Constant(constant), used)) => {
                        if steps.len() + 1 == used {
                            return Err(synthetic(&constant));
                        }
                        return Err(Error::Unsupported(format!(
                            "'{}' is read from a computed value, and only a live value has members",
                            chain.get(used).map_or("", String::as_str)
                        )));
                    }
                    Some((StaticRead::Computed(computed), used)) => {
                        if steps.len() + 1 == used {
                            return Err(computed);
                        }
                        return Ok((after_computed(computed, steps.into_iter().skip(used - 1).collect(), expr, frame, modules)?, None));
                    }
                    None => return Err(not_found),
                }
            }
        },
    };
    walk_steps(current, steps.into_iter().skip(skip).collect(), uninitialised, expr, frame, modules)
}

/// The chain walk with its root already in hand, for a root that is not a name in the
/// frame: a lambda's parameter, bound to the element the program's own code passed it.
/// `tree` must be a Phase 1 chain; its root identifier is replaced by `root`.
pub(super) fn evaluate_chain_from(
    root: &ComPtr<ICorDebugValue>,
    tree: &Expr,
    expr: &str,
    frame: &FrameInfo,
    modules: &Modules,
) -> Result<ComPtr<ICorDebugValue>> {
    let (_, steps) = phase1_chain(tree, expr)?;
    Ok(walk_steps(root.clone(), steps, None, expr, frame, modules)?.0)
}

/// Every step after the root: a field, else a computed property through its getter, else
/// an element. `uninitialised` is the root's origin note, if it has one.
fn walk_steps(
    mut current: ComPtr<ICorDebugValue>,
    steps: Vec<Step>,
    uninitialised: Option<UninitialisedStatic>,
    expr: &str,
    frame: &FrameInfo,
    modules: &Modules,
) -> Result<(ComPtr<ICorDebugValue>, Option<UninitialisedStatic>)> {
    let raw_frame = Some(&frame.frame);
    // Only the *first* step can be refused because the root read as a default: a second
    // step runs only if the first handed back a different value, and that value's nulls
    // are its own.
    let mut taken = 0usize;
    let mut steps = steps.into_iter();
    while let Some(step) = steps.next() {
        let note = if taken == 0 { uninitialised.clone() } else { None };
        taken += 1;
        match step {
            Step::Member(member) => {
                if member == "Length" {
                    if let Some(n) = explained(values::array_length(&current), &note)? {
                        return Ok((synthesize_int(n as i32, frame, modules, &current)?, None));
                    }
                }
                // `Count` is a property, so Phase 1 refuses it in general -- but a value
                // with a collection view has already read the number out of its fields, so
                // this one needs no func-eval (Phase 2, `collections.rs`).
                if member == "Count" {
                    if let Some(n) = values::view_count(&current, modules) {
                        return Ok((synthesize_int(n as i32, frame, modules, &current)?, None));
                    }
                }
                // The field first, always. An auto-property's backing field *is* the
                // property's storage, and reading it hands back a live value that expands;
                // interpreting `get_Amount` instead would answer the same number as a
                // synthetic and silently cost the expansion. Only a member the value layer
                // cannot reach — a computed property — reaches the getter.
                current = match values::member(&current, &member, modules, raw_frame) {
                    Ok(v) => v,
                    // The member threw, as the program's read would (`noneInt.Value`): the
                    // throw is the answer, not a cue to try a getter (2026-10-31).
                    Err(thrown @ Error::Thrown(_)) => return Err(thrown),
                    Err(no_field) => match getter::read_instance(&current, &member, modules, raw_frame) {
                        Some(Ok(v)) => v,
                        // A computed result -- a string the getter built, a number, a
                        // struct copy -- is the answer only when nothing follows it. Until
                        // 2026-10-24 it was returned whatever followed, so
                        // `Polygonal.Kind.Length` answered "polygon".
                        Some(Err(computed @ (Error::Synthetic { .. } | Error::Copy(_)))) if !steps.as_slice().is_empty() => {
                            let rest: Vec<Step> = steps.collect();
                            return Ok((after_computed(computed, rest, expr, frame, modules)?, None));
                        }
                        Some(Err(e)) => return Err(e),
                        None => return Err(grown(no_field, &note)),
                    },
                };
            }
            Step::Index(indices) => {
                // A `List<T>` indexes by position, and the view knows where element i
                // lives, so this needs no func-eval: `element_by_position` answers an
                // array of any rank and that view, and nothing else.
                let positions: Vec<i64> = indices.iter().map(|i| i64::from(*i)).collect();
                let by_position = match explained(values::element_by_position(&current, &positions, modules), &note)? {
                    // An integer key of a keyed collection view: `values::view_lookup`.
                    None if indices.len() == 1 => match view_key(i32::try_from(indices[0]).map_or(CsValue::UInt(indices[0]), CsValue::Int), true) {
                        Some(key) => explained(values::view_lookup(&current, &key, modules), &note)?,
                        None => None,
                    },
                    other => other,
                };
                current = match by_position {
                    Some(element) => element,
                    // Anything else is C#'s *indexer* -- `simpleInt[0]`, `dictis[4]` -- a
                    // property that takes arguments, which M4 runs the way M2 runs a plain
                    // getter. Before M4 this was a refusal naming the type.
                    None => explained(binder::index_by_positions(&current, &indices, expr, frame, modules), &note)?,
                };
            }
        }
    }
    Ok((current, uninitialised))
}

/// The rest of a chain after a member that answered with a computed value rather than a
/// live one: a string's `Length` (its UTF-16 length, as `String.Length` counts), a member of
/// a struct copy (`values::StructCopy`: a field, or a property interpreted against the copy;
/// read through it and walked on if it is live), and a
/// refusal for anything else -- never the computed value standing in for the whole chain.
/// `Ok` is never reached: an answer that is itself computed arrives as its marker error, as
/// every computed answer does.
fn after_computed(mut computed: Error, rest: Vec<Step>, expr: &str, frame: &FrameInfo, modules: &Modules) -> Result<ComPtr<ICorDebugValue>> {
    let mut rest = rest.into_iter();
    while let Some(step) = rest.next() {
        computed = match (computed, step) {
            (Error::Copy(copy), Step::Member(member)) => match getter::copy_member(&copy, &member, modules, Some(&frame.frame)) {
                Ok(live) => return Ok(walk_steps(live, rest.collect(), None, expr, frame, modules)?.0),
                Err(e @ (Error::Synthetic { .. } | Error::Copy(_))) => e,
                Err(e) => return Err(e),
            },
            // A computed string arrives rendered, as a C# literal; read back, it is the text.
            (Error::Synthetic { value, type_name }, Step::Member(member)) if member == "Length" && type_name == "string" => match string_literal(&value) {
                Some(text) => synthetic(&CsValue::Int(text.encode_utf16().count() as i32)),
                None => return Err(Error::Unsupported(format!("'{expr}' is not evaluated: the string's length could not be read"))),
            },
            (Error::Synthetic { type_name, .. }, Step::Member(member)) => {
                return Err(Error::Unsupported(format!(
                    "'{expr}' is not evaluated: '{member}' is read from a computed '{type_name}', and only a live value has members"
                )))
            }
            (_, Step::Index(_)) => return Err(Error::Unsupported(format!("'{expr}' is not evaluated: a computed value cannot be indexed"))),
            (other, _) => return Err(other),
        };
    }
    Err(computed)
}

/// Grow a bare null reference into the sentence that says where the null came from. Any
/// other refusal is left exactly as it was written: the note explains one thing, and a
/// message about a missing field is not it.
pub(super) fn explained<T>(r: Result<T>, note: &Option<UninitialisedStatic>) -> Result<T> {
    r.map_err(|e| grown(e, note))
}

/// The same, for a caller that is already holding the error.
pub(super) fn grown(e: Error, note: &Option<UninitialisedStatic>) -> Error {
    match (&e, note) {
        // The null read through is a static that may be showing an unrun initializer. Under
        // `never` that doubt is the answer, and a doubt is a refusal: hexdbg will not run the
        // initializer to find out. In a mode that runs it, the sentence says the default is
        // the program's own, so the dereference is the program's `NullReferenceException`.
        (Error::Thrown(t), Some(u)) if t.sentence == values::NULL_REFERENCE => {
            if crate::funceval::mode() == crate::settings::FuncEvalMode::Never {
                Error::Message(u.sentence())
            } else {
                Error::thrown(t.type_name.clone(), u.sentence(), None)
            }
        }
        (Error::Message(m), Some(u)) if m == values::NULL_REFERENCE => Error::Message(u.sentence()),
        _ => e,
    }
}

/// One parameter of a lambda the user wrote, bound to the value the debuggee's own code
/// passed it.
///
/// Two readings, because the body uses a parameter in two ways. `n => n > 3` wants it as a
/// C# primitive, which the fold computes with; `p => p.Age > 40` wants it as a *live* value
/// the chain walk can start from, the way it starts from a local. An element of a
/// `List<int>` has only the first (the interpreter holds it as an int32, not as a debuggee
/// value); a `Person` has only the second; a string element has both.
#[derive(Clone)]
pub(super) struct LambdaArg {
    pub(super) name: String,
    pub(super) value: Option<CsValue>,
    pub(super) live: Option<ComPtr<ICorDebugValue>>,
    /// What a refusal calls the value's type: `'Linq.Person'`.
    pub(super) type_name: String,
    /// The third reading (2026-10-26): a struct the program passed by value -- a
    /// `DateTime`, a user's struct -- as the copy the interpretation holds, read through
    /// its members as any struct copy is (`getter::copy_member`) and passed on as one.
    pub(super) copy: Option<values::StructCopy>,
}

/// M5: the body of a lambda the user wrote, with its parameters bound to the values the
/// debuggee's own code passed them.
///
/// **The scope is a wrapper round [`DebuggeeLeaves`], not a change to name resolution.**
/// A lambda parameter is in scope for the body and nowhere else, and it shadows nothing a
/// frame could have: `List<T>.Find`'s `match(_items[i])` is evaluated with `v` bound and
/// then the binding is gone. Wrapping the leaf resolver is the whole mechanism.
///
/// **A parameter at the root of a chain** -- `p => p.Home.City == "Oslo"` -- is walked from
/// the bound value by the same walk a local gets ([`evaluate_chain_from`]): a field first,
/// a computed property through its getter (`p.Initial`), an element. Built 2026-09-24; before
/// it the chain walk looked `p` up in the frame and could only have answered "The name 'p'
/// does not exist".
///
/// **A parameter at the root of a chain that calls something** -- `p.Name.StartsWith('B')`,
/// `p.IsOlderThan(30)`, `p.Age.ToString()` -- is the binder's walk with its root already in
/// hand ([`binder::evaluate_as_value_from`], 2026-09-25): the members walk from the bound
/// value, the call binds its overload against the receiver that walk reached, and the
/// interpreter runs it, exactly as `name.StartsWith('B')` on a local. A parameter held only
/// as a primitive (`n` over a `List<int>`) roots the same walk as a computed receiver, which
/// answers `n.ToString()` and names anything else.
///
/// **A parameter inside an argument** -- `p.Name.StartsWith(p.Home.City)`, `p.IsOlderThan(p.Age
/// - 1)`, and a nested lambda that reads an outer parameter, `people.FindIndex(p =>
/// people.TrueForAll(q => q.Age <= p.Age))` -- resolves through the [lambda scope](LambdaScope)
/// (2026-09-28): the binder evaluates an argument against the frame, and before it does it
/// asks the scope whether the argument names a parameter of a lambda being evaluated. **What
/// is still refused, each by name:** a member of a parameter with no live value, a call on
/// one with neither reading, and a chain that ends at an object, which the fold cannot hold.
struct LambdaLeaves<'a> {
    inner: DebuggeeLeaves<'a>,
    bindings: &'a [LambdaArg],
    /// Whether a leaf that comes to an **object** the program holds -- `p`, `p.Home` -- hands
    /// back (`NotPrimitive`) rather than refusing (2026-10-31), so that an operator over it is
    /// offered to the binder as an operator over two locals is ([`Leaves::operator`]): `p.Home
    /// != null` is reference equality, or the type's own `operator ==` where it declares one.
    /// The refusal it would have been is kept in `object_refusal`, and is the answer where
    /// nothing takes the operator. Off for a pattern's leaves, which keep their sentences.
    objects: bool,
    object_refusal: Option<String>,
}

impl<'a> LambdaLeaves<'a> {
    fn new(inner: DebuggeeLeaves<'a>, bindings: &'a [LambdaArg], objects: bool) -> Self {
        LambdaLeaves { inner, bindings, objects, object_refusal: None }
    }

    /// A leaf that came to an object: handed back with its sentence kept where `objects` is
    /// on, refused with it otherwise.
    fn object(&mut self, sentence: String) -> FoldResult {
        if self.objects {
            self.object_refusal = Some(sentence);
            return Err(FoldError::NotPrimitive);
        }
        Err(FoldError::Leaf(sentence))
    }

    /// What a fold that handed back is refused as: the object leaf's sentence, where one
    /// handed it back.
    fn refusal(&self) -> Option<Error> {
        self.object_refusal.clone().map(Error::Message)
    }
}

impl Leaves for LambdaLeaves<'_> {
    fn leaf(&mut self, expr: &Expr) -> FoldResult {
        // A bare identifier, and only a bare one: `v<int>` is a generic name and not this
        // parameter however it is spelt.
        if let ExprKind::Ident { name, type_args } = &expr.kind {
            if type_args.is_empty() {
                if let Some(arg) = self.bindings.iter().find(|a| &a.name == name) {
                    // A `T?` parameter (`m` over an `int?[]`) is a lifted operand, and the
                    // fold's lifted rules take it (2026-10-26).
                    if let Some(operand) = lifted_parameter(arg) {
                        return Ok(operand);
                    }
                    // A struct copy is no C# primitive: handed back, so an operator over it is
                    // the one its type declares (`evaluate_lambda_body`, 2026-10-26).
                    if arg.value.is_none() && arg.copy.is_some() {
                        return Err(FoldError::NotPrimitive);
                    }
                    // Never a constant, for `DebuggeeLeaves`' own reason: it came out of a
                    // running program, so no implicit constant conversion applies to it.
                    let sentence = format!(
                        "'{name}' is this lambda's parameter and holds a '{}', which is read through its members ({name}.Field) and on its own only as a C# primitive",
                        arg.type_name
                    );
                    return match &arg.value {
                        Some(value) => Ok(Operand::live(value.clone())),
                        // An object the program holds: `p != null` is an operator over it.
                        None if arg.live.is_some() => self.object(sentence),
                        None => Err(FoldError::Leaf(sentence)),
                    };
                }
            }
        }
        let bindings = self.bindings;
        let Some(root) = chain_root(expr) else { return self.inner.leaf(expr) };
        let Some(arg) = bindings.iter().find(|a| a.name == root) else { return self.inner.leaf(expr) };
        let text = expr.span.slice(self.inner.text).unwrap_or_default();
        // `m.HasValue` and `m.Value` on a `T?` parameter: what `Nullable<T>`'s two
        // properties answer, from the value in hand; `m.GetValueOrDefault()` and
        // `m.GetValueOrDefault(x)` likewise (2026-10-26). Anything else of one is refused by name.
        if let Some(operand) = lifted_parameter(arg) {
            if let Some(answer) = get_value_or_default(&operand, root, expr, self) {
                return answer;
            }
            return match &expr.kind {
                ExprKind::Member { name, type_args, null_conditional: false, .. } if type_args.is_empty() && name == "HasValue" => {
                    Ok(Operand::live(CsValue::Bool(!operand.is_null())))
                }
                ExprKind::Member { name, type_args, null_conditional: false, .. } if type_args.is_empty() && name == "Value" => {
                    if operand.is_null() {
                        Err(FoldError::Prim(primitive::PrimError::NoValue))
                    } else {
                        Ok(operand.unlifted())
                    }
                }
                // Anything else is `Nullable<T>`'s own member, read from the copy the
                // parameter also holds (2026-10-31): `m.ToString()`, `m.Equals(4)`,
                // `m.GetHashCode()` interpreted against it, `m.Value.CompareTo(5)` walked on
                // from its `Value`. Nothing is made or run in the program.
                _ => match &arg.copy {
                    Some(copy) => match binder::evaluate_as_value_from_copy(copy, root, expr, self.inner.text, self.inner.frame, self.inner.modules) {
                        Some(Ok(value)) => Ok(Operand::live(value)),
                        Some(Err(e)) => Err(leaf_failed(e)),
                        None => Err(FoldError::Leaf(format!(
                            "'{text}' is not evaluated: it is rooted at this lambda's parameter '{root}' in a shape neither the member walk nor the binder takes"
                        ))),
                    },
                    None => Err(FoldError::Leaf(format!(
                        "'{text}' is not evaluated: '{root}' is this lambda's parameter and holds a '{}', of which only the value, HasValue, Value and GetValueOrDefault are read",
                        arg.type_name
                    ))),
                },
            };
        }
        let frame = self.inner.frame;
        let modules = self.inner.modules;
        // A struct copy (2026-10-26): every chain from it is the copy's own walk -- a field
        // from the copy, a property's getter and a call interpreted against it.
        if let (None, None, Some(copy)) = (&arg.live, &arg.value, &arg.copy) {
            return match binder::evaluate_as_value_from_copy(copy, root, expr, self.inner.text, frame, modules) {
                Some(Ok(value)) => Ok(Operand::live(value)),
                Some(Err(Error::Unsupported(m))) if m.is_empty() => Err(FoldError::NotPrimitive),
                Some(Err(e)) => Err(leaf_failed(e)),
                None => Err(FoldError::Leaf(format!(
                    "'{text}' is not evaluated: it is rooted at this lambda's parameter '{root}' in a shape neither the member walk nor the binder takes"
                ))),
            };
        }
        // Not a plain chain of members and literal indexes: a call somewhere in it, an
        // index by an expression, a `?.`. The binder's shape, walked from the bound value;
        // an argument that names a parameter is the scope's (`LambdaScope`), which the
        // binder asks before the frame.
        if phase1_chain(expr, self.inner.text).is_err() {
            // A parameter with neither reading -- a struct element, an object the
            // evaluation built -- has nothing a call could be bound on.
            if arg.live.is_none() && arg.value.is_none() {
                return Err(FoldError::Leaf(format!(
                    "'{root}' is this lambda's parameter and holds a '{}' the evaluation has neither as a C# primitive nor as a value in the program, so a method of it is not called",
                    arg.type_name
                )));
            }
            let (live, computed) = (arg.live.as_ref(), arg.value.as_ref());
            return match binder::evaluate_as_value_from(live, computed, root, expr, self.inner.text, frame, modules) {
                Some(Ok(value)) => Ok(Operand::live(value)),
                Some(Err(e)) => Err(leaf_failed(e)),
                None => Err(FoldError::Leaf(format!(
                    "'{text}' is not evaluated: it is rooted at this lambda's parameter '{root}' in a shape neither the member walk nor the binder takes"
                ))),
            };
        }
        let Some(live) = &arg.live else {
            return Err(FoldError::Leaf(format!(
                "'{root}' is this lambda's parameter and holds a '{}' the evaluation has only as a value, not as one in the program, so a member of it is not read",
                arg.type_name
            )));
        };
        match evaluate_chain_from(live, expr, self.inner.text, frame, modules) {
            Ok(value) => match primitive_of(&value, modules, frame) {
                Some(read) => Ok(read_operand(read)),
                // `p.Home`: an object, whose `!= null` is the binder's operator (2026-10-31).
                None => {
                    let sentence = not_a_primitive(text, &value, frame, modules);
                    self.object(sentence)
                }
            },
            // `p.Name.Length` on a string is synthesized, as the chain walk does for a local.
            Err(Error::Synthetic { value, type_name }) => {
                parse_primitive(&value, &type_name).map(Operand::live).ok_or(FoldError::NotPrimitive)
            }
            Err(other) => Err(leaf_failed(other)),
        }
    }

    /// An operator over a parameter held as a struct copy, nested in another operator --
    /// `s > spots[0] && s.X > 3` (2026-10-26): the frame's resolver binds it, and the binder
    /// reads `s` through the lambda scope, as `evaluate_lambda_body` does for a body that is
    /// the operator alone.
    /// An operand C# does not evaluate, typed from declarations by the frame's typer -- only
    /// where it names none of this lambda's parameters, which that typer would look up in the
    /// frame instead (2026-11-02).
    fn static_operand(&mut self, expr: &Expr) -> Option<Operand> {
        let names: Vec<&str> = self.bindings.iter().map(|a| a.name.as_str()).collect();
        if mentions(expr, &names).is_some() {
            return None;
        }
        self.inner.static_operand(expr)
    }

    fn operator(&mut self, expr: &Expr) -> FoldResult {
        let answer = self.inner.operator(expr);
        // The operator took the object a leaf handed back: that leaf's refusal is not the
        // expression's any more.
        if answer.is_ok() {
            self.object_refusal = None;
        }
        answer
    }
}

/// The identifier a chain of members, indices and calls is rooted at, if it is rooted at
/// one at all. `p.Name.Length` and `p[0].X` and `p.Get()` all answer `p`.
pub(super) fn chain_root(expr: &Expr) -> Option<&str> {
    match &expr.kind {
        ExprKind::Ident { name, .. } | ExprKind::PseudoVar(name) => Some(name),
        ExprKind::Member { receiver, .. } | ExprKind::Index { receiver, .. } => chain_root(receiver),
        ExprKind::Invoke { callee, .. } => chain_root(callee),
        ExprKind::Paren(inner) => chain_root(inner),
        _ => None,
    }
}

/// The sentence for a chain in a lambda body that came to an object: the fold computes
/// with primitives and cannot hold one. One sentence for both walks (the member walk and
/// the binder's), because difftest fingerprints on the text.
pub(super) fn not_a_primitive(text: &str, value: &ComPtr<ICorDebugValue>, frame: &FrameInfo, modules: &Modules) -> String {
    let what = values::describe(value, modules, Some(&frame.frame))
        .map(|d| d.type_name)
        .unwrap_or_else(|_| "an unnamed type".into());
    format!("'{text}' is a '{what}', and a lambda's body is evaluated only when it comes to a C# primitive")
}

/// The first of `names` that `expr` mentions as a bare identifier, anywhere in it. Every
/// node kind is listed rather than defaulted, so a node added to the grammar with children
/// is a compile error here rather than a silent miss.
pub(super) fn mentions<'n>(expr: &Expr, names: &[&'n str]) -> Option<&'n str> {
    use csharp_expr::ast::InterpolationPart;
    fn any<'a, 'n>(exprs: impl Iterator<Item = &'a Expr>, names: &[&'n str]) -> Option<&'n str> {
        let mut exprs = exprs;
        exprs.find_map(|e| mentions(e, names))
    }
    match &expr.kind {
        ExprKind::Ident { name, .. } => names.iter().copied().find(|n| n == name),
        ExprKind::Literal(_)
        | ExprKind::PseudoVar(_)
        | ExprKind::This
        | ExprKind::Base
        | ExprKind::PredefinedType(_)
        | ExprKind::TypeOf(_)
        | ExprKind::SizeOf(_)
        | ExprKind::Default(_) => None,
        ExprKind::Member { receiver, .. } => mentions(receiver, names),
        ExprKind::Invoke { callee, args } => {
            mentions(callee, names).or_else(|| any(args.iter().map(|a| &a.value), names))
        }
        ExprKind::Index { receiver, args, .. } => mentions(receiver, names).or_else(|| any(args.iter(), names)),
        ExprKind::Unary { operand, .. }
        | ExprKind::Cast { operand, .. }
        | ExprKind::As { operand, .. }
        | ExprKind::Is { operand, .. } => mentions(operand, names),
        ExprKind::Binary { left, right, .. } | ExprKind::Coalesce { left, right } => {
            mentions(left, names).or_else(|| mentions(right, names))
        }
        ExprKind::Conditional { condition, when_true, when_false } => {
            any([condition, when_true, when_false].into_iter().map(|b| &**b), names)
        }
        ExprKind::New { args, initializer, array_sizes, .. } => any(args.iter().map(|a| &a.value), names)
            .or_else(|| any(initializer.iter(), names))
            .or_else(|| any(array_sizes.iter(), names)),
        ExprKind::NameOf(inner) | ExprKind::Checked(inner) | ExprKind::Unchecked(inner) | ExprKind::Paren(inner) => {
            mentions(inner, names)
        }
        // A nested lambda's own parameters could shadow an outer one; refusing the shadowed
        // spelling too is the safe side, and nothing in a debugger expression writes it.
        ExprKind::Lambda { body, .. } => mentions(body, names),
        ExprKind::Tuple(elements) => any(elements.iter().map(|e| &e.value), names),
        ExprKind::Interpolation(parts) => parts.iter().find_map(|part| match part {
            InterpolationPart::Text(_) => None,
            InterpolationPart::Hole { expr, alignment, .. } => {
                mentions(expr, names).or_else(|| alignment.as_ref().and_then(|a| mentions(a, names)))
            }
        }),
        ExprKind::Assign { target, value, .. } => mentions(target, names).or_else(|| mentions(value, names)),
        ExprKind::IsPattern { operand, pattern } => mentions(operand, names).or_else(|| pattern_mentions(pattern, names)),
        ExprKind::Switch { governing, arms } => mentions(governing, names).or_else(|| {
            arms.iter().find_map(|arm| {
                pattern_mentions(&arm.pattern, names)
                    .or_else(|| arm.guard.as_ref().and_then(|g| mentions(g, names)))
                    .or_else(|| mentions(&arm.value, names))
            })
        }),
    }
}

/// [`mentions`] for the expressions inside a pattern: its constants and relational
/// operands. A subpattern's name is a member's, never a variable's, and a designation
/// declares rather than mentions.
fn pattern_mentions<'n>(pattern: &csharp_expr::ast::Pattern, names: &[&'n str]) -> Option<&'n str> {
    use csharp_expr::ast::PatternKind;
    match &pattern.kind {
        PatternKind::Constant(value) | PatternKind::Relational { value, .. } => mentions(value, names),
        PatternKind::Type(_) | PatternKind::Declaration { .. } | PatternKind::Var(_) | PatternKind::Discard => None,
        PatternKind::Not(inner) | PatternKind::Paren(inner) => pattern_mentions(inner, names),
        PatternKind::Slice(inner) => inner.as_ref().and_then(|p| pattern_mentions(p, names)),
        PatternKind::And(a, b) | PatternKind::Or(a, b) => pattern_mentions(a, names).or_else(|| pattern_mentions(b, names)),
        PatternKind::Recursive { positional, properties, .. } => positional
            .iter()
            .chain(properties.iter())
            .flatten()
            .find_map(|sub| pattern_mentions(&sub.pattern, names)),
        PatternKind::List { patterns, .. } => patterns.iter().find_map(|p| pattern_mentions(p, names)),
    }
}

/// The parameters of every lambda body being evaluated, innermost last: the scope a lambda
/// the user wrote closes over.
///
/// **Why a scope and not an argument.** A lambda's body is not evaluated by the code that
/// bound it. `people.FindIndex(p => people.TrueForAll(q => q.Age <= p.Age))` binds `p` in
/// [`evaluate_lambda_body`]; the body calls `TrueForAll`, the binder builds a *new*
/// interpreter run for it, `TrueForAll`'s IL calls the inner delegate, and
/// `DebuggeeMemory::invoke_delegate` evaluates `q.Age <= p.Age` with `q` bound -- three
/// layers down, through CoreLib's IL, which carries no word of ours. The binder's
/// `argument()` is in the same position for `p.Name.StartsWith(p.Home.City)`. What they
/// share is this thread: an evaluation runs start to finish on the controller thread, so
/// the bindings live here for exactly as long as the body that bound them runs, and a
/// guard takes them off again however it ends.
///
/// **Keyed by the expression's text.** A frame of the scope is visible only to an
/// evaluation of the same text -- the one the user typed, which is what every span in a
/// lambda's body indexes into. Anything else evaluated meanwhile (a `DebuggerDisplay`
/// fragment reached by a getter) has its own text and cannot see a `p` it never declared.
pub(super) struct LambdaScope;

thread_local! {
    static LAMBDA_SCOPE: std::cell::RefCell<Vec<(String, Vec<LambdaArg>)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Takes one lambda's bindings off the scope when the body that pushed them is done.
pub(super) struct ScopeGuard;

impl Drop for ScopeGuard {
    fn drop(&mut self) {
        LAMBDA_SCOPE.with(|scope| {
            scope.borrow_mut().pop();
        });
    }
}

impl LambdaScope {
    fn enter(text: &str, bindings: &[LambdaArg]) -> ScopeGuard {
        LAMBDA_SCOPE.with(|scope| scope.borrow_mut().push((text.to_string(), bindings.to_vec())));
        ScopeGuard
    }

    /// Every binding an evaluation of `text` can see, innermost first, so a nested
    /// lambda's parameter hides an outer one of the same name as C# scoping does.
    pub(super) fn visible(text: &str) -> Vec<LambdaArg> {
        LAMBDA_SCOPE.with(|scope| {
            scope
                .borrow()
                .iter()
                .rev()
                .filter(|(source, _)| source == text)
                .flat_map(|(_, bindings)| bindings.iter().cloned())
                // the variables a pattern of the same expression has bound (2026-10-25)
                .chain(patterns::bound(text))
                .collect()
        })
    }
}

/// An argument of a call or an index inside a lambda body, when it names one of the
/// scope's parameters, as the fold sees it: `p.Age - 1`. `None` when it names none, and
/// the caller evaluates it against the frame as before. The binder tries a chain rooted
/// at a parameter first, because that keeps a live value live; this is the rest.
pub(super) fn fold_under_scope(expr: &Expr, text: &str, visible: &[LambdaArg], frame: &FrameInfo, modules: &Modules) -> Result<Operand> {
    let mut leaves = LambdaLeaves::new(DebuggeeLeaves { text, frame, modules }, visible, true);
    match fold::fold(expr, &mut leaves) {
        // A `T?` is handed on as one (`Operand::lifted`), and the caller types it `T?`
        // (2026-10-26).
        Ok(operand) => Ok(operand),
        Err(fold::FoldError::Prim(e)) => Err(e.into()),
        Err(fold::FoldError::Leaf(m)) => Err(Error::Message(m)),
        Err(fold::FoldError::Thrown(t)) => Err(Error::Thrown(t)),
        Err(fold::FoldError::NotPrimitive) => Err(leaves.refusal().unwrap_or_else(|| Error::Unsupported(String::new()))),
    }
}

/// Evaluate a lambda's body under its parameter bindings, for [`cil::Memory::invoke_delegate`].
pub(super) fn evaluate_lambda_body(
    body: &Expr,
    text: &str,
    bindings: &[LambdaArg],
    frame: &FrameInfo,
    modules: &Modules,
) -> Result<Operand> {
    let _scope = LambdaScope::enter(text, bindings);
    let visible = LambdaScope::visible(text);
    let mut leaves = LambdaLeaves::new(DebuggeeLeaves { text, frame, modules }, &visible, true);
    match fold::fold(body, &mut leaves) {
        // A `T?` answer is handed back as the lifted operand it is (2026-10-31; refused by name
        // until then): `invoke_delegate` makes it the `Nullable<U>` the delegate returns.
        Ok(operand) => Ok(operand),
        Err(fold::FoldError::Prim(e)) => Err(e.into()),
        Err(fold::FoldError::Leaf(m)) => Err(Error::Message(m)),
        Err(fold::FoldError::Thrown(t)) => Err(Error::Thrown(t)),
        // An operator over a parameter held as a struct copy -- `d > dates[0]` -- is the one
        // its type declares, bound and run as for two locals (2026-10-26).
        // So is one over an object a parameter reaches (`p.Home != null`, 2026-10-31).
        Err(fold::FoldError::NotPrimitive) => match binder::operator_as_value(body, text, frame, modules) {
            Some(Ok(value)) => Ok(Operand::live(value)),
            Some(Err(Error::Unsupported(m))) if m.is_empty() => Err(leaves.refusal().unwrap_or_else(|| not_folded(body, &visible))),
            Some(Err(e)) => Err(e),
            None => Err(leaves.refusal().unwrap_or_else(|| not_folded(body, &visible))),
        },
    }
}

/// Why a lambda body the fold handed back is not evaluated: a body that *is* a parameter held
/// as a struct copy names it (handing a struct back to the program's code is not built);
/// anything else keeps the sentence it had.
fn not_folded(body: &Expr, bindings: &[LambdaArg]) -> Error {
    if let ExprKind::Ident { name, type_args } = &unparenthesised(body).kind {
        if let Some(arg) = bindings.iter().find(|a| &a.name == name && a.copy.is_some()).filter(|_| type_args.is_empty()) {
            return Error::Unsupported(format!(
                "this lambda answers its parameter '{name}', a '{}' held as a copy, and handing a struct back to the program's code is not built yet",
                arg.type_name
            ));
        }
    }
    Error::Unsupported("the body of this lambda is not an expression this evaluator folds".into())
}

/// The struct a lambda body answers when the body is **a parameter held as a struct copy**,
/// or a chain of members from one that comes to a struct (2026-10-26): `spots.Select(s =>
/// s)`, `dates.Select(d => d.Date)`. `Some(i)` with `None` is the parameter itself, `args[i]`
/// as the delegate was passed it; `Some(copy)` is a struct the walk came to, which the caller
/// takes back into its interpretation (`DebuggeeMemory::import`). It goes back to the
/// program's code as the value its delegate returns, a value of the iterator the evaluation
/// built and never a write into the program; what comes out of the chain is shown as a copy,
/// read-only as the user decided for every copy. A `T?` and a decimal are not these (their
/// readings are the fold's), and any other body is `None`.
pub(super) enum LambdaStruct {
    Parameter(usize),
    Copy(values::StructCopy),
}

pub(super) fn lambda_body_struct(body: &Expr, text: &str, bindings: &[LambdaArg], frame: &FrameInfo, modules: &Modules) -> Option<LambdaStruct> {
    let inner = unparenthesised(body);
    if let ExprKind::Ident { name, type_args } = &inner.kind {
        if !type_args.is_empty() {
            return None;
        }
        // A `T?` parameter's copy is not this: its reading is the lifted one (2026-10-31).
        return bindings.iter().position(|a| &a.name == name && a.copy.as_ref().is_some_and(|c| !c.nullable)).map(LambdaStruct::Parameter);
    }
    let root = chain_root(inner)?;
    let copy = bindings.iter().find(|a| a.name == root)?.copy.as_ref().filter(|c| !c.nullable)?;
    let _scope = LambdaScope::enter(text, bindings);
    binder::struct_from_copy(copy, root, inner, text, frame, modules).map(LambdaStruct::Copy)
}

/// What a lambda body that is a chain from a live parameter comes to, for
/// [`lambda_body_object`]'s caller to hand back as the value its delegate returns.
pub(super) enum LambdaLive {
    /// A reference the program holds that is not a string (`p => p.Home`, `p => p`).
    Object(ComPtr<ICorDebugValue>),
    /// A null of a class type that is not `string` (`p => p.Home` where it has none,
    /// 2026-10-26): the delegate returns null, as the program's would.
    Null,
    /// A struct the program holds (`t => t.Start`, a `DateTime` field, 2026-10-26): taken
    /// into the interpretation as a copy (`DebuggeeMemory::to_stack`), read-only as every copy
    /// is. Never a `T?` (the lifted reading's), a decimal or an enum (the fold's).
    Struct(ComPtr<ICorDebugValue>),
    /// A struct a getter on the chain computed (`t => t.Start.Date`), as the copy the walk
    /// ended at, taken back by `DebuggeeMemory::import` as `lambda_body_struct`'s is.
    Copy(values::StructCopy),
}

/// The value a lambda body comes to, when it is a chain of members and literal indexes
/// rooted at one of its live parameters and ends at a reference the program holds that is
/// not a string (`p => p.Home`, `p => p`), a null of a class type, or a struct the program
/// holds (`t => t.Start`); `None` for any other body, which the fold evaluates. A string, a
/// number, a decimal and a `T?` stay the fold's, which hands them on as before.
///
/// **A chain that reads through a null** (`t => t.Next.Next` where `t.Next` is null,
/// 2026-10-26) is the program's `NullReferenceException`, returned as the throw it is, for the
/// caller to raise where the delegate was invoked (`cil::Memory::delegate_threw`). What kept
/// it a refusal until then was the null *answer* beside it: a chain that came to a null object
/// was refused as not a C# primitive, so an operator that met that element first (`ConvertAll`,
/// `First()`) never reached the element that throws.
pub(super) fn lambda_body_object(
    body: &Expr,
    text: &str,
    bindings: &[LambdaArg],
    frame: &FrameInfo,
    modules: &Modules,
) -> Result<Option<LambdaLive>> {
    let mut inner = body;
    while let ExprKind::Paren(e) = &inner.kind {
        inner = e;
    }
    let Some(root) = chain_root(inner) else { return Ok(None) };
    let Some(arg) = bindings.iter().find(|a| a.name == root) else { return Ok(None) };
    let Some(live) = &arg.live else { return Ok(None) };
    if phase1_chain(inner, text).is_err() {
        // A call on the way that comes to a struct (`t => t.Start.AddDays(1)`): the copy
        // the binder's walk ends at. Anything else is the fold's, as before.
        let _scope = LambdaScope::enter(text, bindings);
        return match binder::struct_from_live(live, root, inner, text, frame, modules) {
            Some(Ok(copy)) => Ok(Some(LambdaLive::Copy(copy))),
            Some(Err(e)) => Err(e),
            None => Ok(None),
        };
    }
    let value = match evaluate_chain_from(live, inner, text, frame, modules) {
        Ok(value) => value,
        // A read through a null: the program's own throw, raised where the delegate was
        // invoked, whatever the chain would have come to. (The fold's walk of the same chain
        // raises the same throw; taken here, the chain is walked once.)
        Err(e @ Error::Thrown(_)) => return Err(e),
        // A struct a getter on the way computed (`t => t.Start.Date`): the copy the walk
        // came to, as a chain from a copy hands one back (`lambda_body_struct`). A `T?` is
        // the lifted reading's.
        Err(Error::Copy(copy)) if !copy.nullable =>return Ok(Some(LambdaLive::Copy(copy))),
        // A computed member, or another failure: the fold's to say, as before.
        Err(_) => return Ok(None),
    };
    if primitive_of(&value, modules, frame).is_some() || lifted_of(&value, modules, frame).is_some() {
        return Ok(None);
    }
    let peeled = values::peel(&value)?;
    let mut et = 0u32;
    com_call!(peeled.ty, GetType, &mut et)?;
    if matches!(et, ELEMENT_TYPE_CLASS | ELEMENT_TYPE_OBJECT | ELEMENT_TYPE_SZARRAY | ELEMENT_TYPE_ARRAY) {
        // `primitive_of` took a null string, so a null here is of another class type.
        return Ok(Some(if peeled.is_null { LambdaLive::Null } else { LambdaLive::Object(value) }));
    }
    // A struct the program holds (2026-10-26): what the delegate returns is a copy of it.
    // An enum reads as its underlying number on the stack and stays the fold's.
    if et == ELEMENT_TYPE_VALUETYPE && values::stack_element_type(&peeled, modules)? == ELEMENT_TYPE_VALUETYPE {
        return Ok(Some(LambdaLive::Struct(value)));
    }
    Ok(None)
}

/// The fold's leaves, resolved against the debuggee: an identifier, a field, an element —
/// anything the Phase 1 chain walk can already reach — read and described as a C# value.
///
/// A leaf is **never** a constant expression, however constant it looks: `1u + i` is a
/// `long` where `1u + 1` is a `uint`, and the difference is exactly that `i` was read out
/// of a running program (§10.2.11). [`Operand::live`] is what records that.
pub(super) struct DebuggeeLeaves<'a> {
    /// The whole expression, so a leaf's own text can be sliced out of it by span — the
    /// chain walk's messages quote what the user wrote.
    pub(super) text: &'a str,
    pub(super) frame: &'a FrameInfo,
    pub(super) modules: &'a Modules,
}

impl Leaves for DebuggeeLeaves<'_> {
    fn leaf(&mut self, expr: &Expr) -> FoldResult {
        let text = expr.span.slice(self.text).unwrap_or_default();
        // `nameof(x)` is a constant string, bound and never evaluated (2026-10-24).
        if let ExprKind::NameOf(inner) = &expr.kind {
            return names::name_of(inner, self.text, self.frame, self.modules)
                .map(|name| Operand::constant(CsValue::String(name)))
                .map_err(|e| match e {
                    Error::Message(m) => FoldError::Leaf(m),
                    other => leaf_failed(other),
                });
        }
        // `$"x{local}"`: each hole's text, as the hole's own `ToString()` gives it (2026-10-24).
        if let ExprKind::Interpolation(parts) = &expr.kind {
            return binder::interpolate(parts, self.text, self.frame, self.modules)
                .map(|text| Operand::live(CsValue::String(text)))
                .map_err(|e| match e {
                    Error::Message(m) | Error::Unsupported(m) => FoldError::Leaf(m),
                    other => leaf_failed(other),
                });
        }
        // `x is T` (2026-10-24), `x is <pattern>`, a `switch`, and a variable a pattern
        // declared (2026-10-25): `patterns`' own leaves.
        if let Some(answer) = patterns::leaf(expr, self.text, self.frame, self.modules) {
            return answer;
        }
        // `default` with no type and nothing to take one from (C#'s CS8716); a target-typed
        // one is the fold's (a cast, an operator's other operand).
        if let ExprKind::Default(None) = &expr.kind {
            return Err(FoldError::Leaf("There is no target type for the default literal.".to_string()));
        }
        // Shape decides here too: a leaf that is not a chain — a call, an indexer, a
        // generic name — is M2's or M3's and hands back, so the whole expression keeps the
        // one refusal sentence rather than acquiring a confusing one about its operand.
        if phase1_chain(expr, text).is_err() {
            // A call is a leaf the fold can use as an operand: `A_string.ToString() ??
            // str_null` is four of these in the corpus. Everything else that is not a
            // chain hands back, so the whole expression keeps one refusal sentence rather
            // than acquiring a confusing one about its operand.
            return match binder::evaluate_as_value(expr, self.text, self.frame, self.modules) {
                Some(Ok(binder::Leaf::Value(value))) => Ok(Operand::live(value)),
                Some(Ok(binder::Leaf::Nullable(copy))) => lifted_of_copy(&copy).ok_or(FoldError::NotPrimitive),
                Some(Err(Error::Unsupported(m))) if m.is_empty() => Err(FoldError::NotPrimitive),
                Some(Err(e)) => Err(leaf_failed(e)),
                None => Err(FoldError::NotPrimitive),
            };
        }
        let described = match evaluate_chain(expr, text, self.frame, self.modules) {
            // A `Nullable<T>` the program holds is a lifted operand (2026-10-26).
            Ok(value) => match primitive_of(&value, self.modules, self.frame) {
                None => return lifted_of(&value, self.modules, self.frame).ok_or(FoldError::NotPrimitive),
                read => read,
            },
            // `array.Length` is already a computed integer rather than a live value.
            Err(Error::Synthetic { value, type_name }) => parse_primitive(&value, &type_name),
            // The leaf is a chain and failed on its own terms. That message names the
            // actual blocker — "it is a property or method, and those are Phase 3" — and
            // is more use than a sentence about operators, so it is carried out.
            Err(other) => return Err(leaf_failed(other)),
        };
        described.map(read_operand).ok_or(FoldError::NotPrimitive)
    }

    /// An operator over a program type nested in another operator (`spots[1] > spots[0] &&
    /// spots[1].X > 3`, 2026-10-26): bound and run by the binder as at the root
    /// ([`binder::operator_as_value`]), and its answer an operand when it is a C# primitive.
    /// A throw is the whole expression's; an answer that is no primitive (a struct the
    /// operator built) hands back, as does a shape the binder does not take.
    /// The operand C# does not evaluate, by its declared type (`binder::static_type_name`):
    /// a `T?` with no value, a null `string`, a `T`'s zero -- never a constant, so it takes
    /// no constant conversion it would not have had.
    fn static_operand(&mut self, expr: &Expr) -> Option<Operand> {
        let name = binder::static_type_name(expr, self.text, self.frame, self.modules)?;
        if let Some(inner) = name.strip_suffix('?') {
            let ty = binder::cs_type(inner).filter(|t| !matches!(t, CsType::String | CsType::Null))?;
            return Some(Operand::nullable(None, ty));
        }
        match binder::cs_type(&name)? {
            CsType::String => Some(Operand::null_string()),
            CsType::Null => None,
            other => names::zero_of(other).map(Operand::live),
        }
    }

    fn operator(&mut self, expr: &Expr) -> FoldResult {
        match binder::operator_as_value(expr, self.text, self.frame, self.modules) {
            Some(Ok(value)) => Ok(read_operand(value)),
            Some(Err(Error::Unsupported(m))) if m.is_empty() => Err(FoldError::NotPrimitive),
            Some(Err(e)) => Err(leaf_failed(e)),
            None => Err(FoldError::NotPrimitive),
        }
    }
}

/// A leaf that failed, as the fold carries it: a throw stays a throw (`EVALUATOR.md` section 8
/// question 4) -- `Probes.FiveAsLong + 1` threw what its operand threw -- and anything else is
/// the leaf's own sentence.
fn leaf_failed(e: Error) -> FoldError {
    match e {
        Error::Thrown(thrown) => FoldError::Thrown(thrown),
        other => FoldError::Leaf(other.to_string()),
    }
}

/// A primitive read out of the debuggee as an operand. `primitive_of` answers `Null` only
/// for a `string` that holds null, so that null is a `string` to the operators.
fn read_operand(value: CsValue) -> Operand {
    match value {
        CsValue::Null => Operand::null_string(),
        other => Operand::live(other),
    }
}

/// A `Nullable<T>` the program holds, of a C# primitive `T`, as the lifted operand it is to
/// the operators: `someInt` is the `int?` 7, `noneInt` an `int?` with no value. `None` for
/// any other value.
fn lifted_of(value: &ComPtr<ICorDebugValue>, modules: &Modules, frame: &FrameInfo) -> Option<Operand> {
    let described = values::describe(value, modules, Some(&frame.frame)).ok()?;
    let underlying = binder::cs_type(described.type_name.strip_suffix('?')?)?;
    if underlying == CsType::String {
        return None;
    }
    if described.value == "null" {
        return Some(Operand::nullable(None, underlying));
    }
    Some(Operand::nullable(Some(parse_primitive(&described.value, underlying.name())?), underlying))
}

/// A `Nullable<T>` a call returned (a copy, `values::StructCopy::nullable`), of a C# primitive
/// `T`, as the lifted operand it is: `ledger.Peek(2)` the `int?` 27, `ledger.Peek(5)` an
/// `int?` with no value. `None` for any other `T` (an enum's, a struct's).
fn lifted_of_copy(copy: &values::StructCopy) -> Option<Operand> {
    let underlying = binder::cs_type(copy.type_name.strip_suffix('?')?)?;
    if underlying == CsType::String {
        return None;
    }
    match copy.field("hasValue") {
        Err(Error::Synthetic { value, .. }) if value == "false" => Some(Operand::nullable(None, underlying)),
        Err(Error::Synthetic { value, .. }) if value == "true" => match copy.field("value") {
            Err(Error::Synthetic { value, .. }) => Some(Operand::nullable(Some(parse_primitive(&value, underlying.name())?), underlying)),
            _ => None,
        },
        _ => None,
    }
}

/// `x.GetValueOrDefault()` and `x.GetValueOrDefault(y)` where `x` is the identifier `root` and
/// holds the `T?` `nullable`: `Nullable<T>`'s two methods, answered from the value in hand --
/// the value, else `T`'s zero, else `y` converted to `T` (C# §10.2.3/§10.2.11: an implicit
/// numeric or constant conversion; anything else is the compiler's CS1503, and a count other
/// than none or one CS1501, in its words). The argument is evaluated whether or not it is
/// used, as a call's argument is. `None` for any other shape. Checked on the .NET 10 runtime
/// and compiler (2026-10-26).
fn get_value_or_default(nullable: &Operand, root: &str, expr: &Expr, leaves: &mut dyn Leaves) -> Option<FoldResult> {
    let ExprKind::Invoke { callee, args } = &expr.kind else { return None };
    let ExprKind::Member { receiver, name, type_args, null_conditional: false } = &callee.kind else { return None };
    if name != "GetValueOrDefault" || !type_args.is_empty() || !matches!(&receiver.kind, ExprKind::Ident { name, type_args } if name == root && type_args.is_empty()) {
        return None;
    }
    if args.iter().any(|a| a.name.is_some() || a.modifier.is_some()) {
        return None;
    }
    let ty = nullable.ty();
    Some((|| match args.as_slice() {
        [] => match &nullable.value {
            CsValue::Null => names::zero_of(ty).map(Operand::live).ok_or(FoldError::NotPrimitive),
            value => Ok(Operand::live(value.clone())),
        },
        [given] => {
            let given = fold::fold(&given.value, leaves)?;
            let reaches = !given.lifted
                && given.null_of.is_none()
                && !given.is_null()
                && (primitive::implicit_numeric_conversion(given.ty(), ty) || (given.constant && primitive::constant_converts(&given.value, ty)));
            if !reaches {
                return Err(FoldError::Leaf(format!("Argument 1: cannot convert from '{}' to '{}'", given.type_name(), ty.name())));
            }
            match &nullable.value {
                CsValue::Null => Ok(Operand::live(primitive::convert(&given.value, ty)?)),
                value => Ok(Operand::live(value.clone())),
            }
        }
        more => Err(FoldError::Leaf(format!("No overload for method 'GetValueOrDefault' takes {} arguments", more.len()))),
    })())
}

/// A lambda's parameter that is a `T?` of a C# primitive (`DebuggeeMemory::lambda_arg` binds
/// one with its value, or `Null`, and the type `T?`), as a lifted operand.
fn lifted_parameter(arg: &LambdaArg) -> Option<Operand> {
    let underlying = binder::cs_type(arg.type_name.strip_suffix('?')?)?;
    match arg.value.as_ref()? {
        CsValue::Null => Some(Operand::nullable(None, underlying)),
        value if value.ty() == underlying => Some(Operand::nullable(Some(value.clone()), underlying)),
        _ => None,
    }
}

/// A folded answer as the session renders it: a null `string` keeps its type, and a `T?`
/// is its value, or `null`, typed `T?` -- as a `Nullable<T>` the program holds renders.
pub(super) fn folded(operand: &Operand) -> Error {
    if operand.lifted {
        let type_name = operand.type_name();
        if operand.is_null() {
            return Error::Synthetic { value: "null".into(), type_name };
        }
        return match synthetic(&operand.value) {
            Error::Synthetic { value, .. } => Error::Synthetic { value, type_name },
            other => other,
        };
    }
    match (&operand.value, operand.null_of) {
        (CsValue::Null, Some(ty)) => Error::Synthetic { value: "null".into(), type_name: ty.name().to_string() },
        (value, _) => synthetic(value),
    }
}

/// A live value read as a C# primitive, or `None` when it is not one.
///
/// It goes through `values::describe` rather than re-reading the bytes, so a computed
/// value and a displayed one can never disagree about what the debuggee holds — the
/// rendering is the engine's single source for that, and `float_text`'s shortest
/// round-trip means parsing it back is exact.
pub(super) fn primitive_of(value: &ComPtr<ICorDebugValue>, modules: &Modules, frame: &FrameInfo) -> Option<CsValue> {
    // An object of a class or an array is never a primitive, and describing one first counts
    // its rows and renders its presentation (a `[DebuggerDisplay]`, a `ToString()` override)
    // for a text nobody reads: 17% of an evaluation's instructions on an ASP.NET controller
    // stop (callgrind, 2026-11-02), mostly the receivers of extension calls.
    if let Ok(peeled) = values::peel(value) {
        if !peeled.is_null
            && values::effective_element_type(&peeled, modules)
                .is_ok_and(|et| matches!(et, ELEMENT_TYPE_CLASS | ELEMENT_TYPE_OBJECT | ELEMENT_TYPE_SZARRAY | ELEMENT_TYPE_ARRAY))
        {
            return None;
        }
    }
    let described = values::describe(value, modules, Some(&frame.frame)).ok()?;
    // A null string is still a string, and `testString1 + testString2` with a null
    // `testString1` is "test" — so this one null has to come through.
    if described.type_name == "string" {
        return Some(match values::string_text(value).ok()? {
            Some(text) => CsValue::String(text),
            None => CsValue::Null,
        });
    }
    // A null of any other reference type hands back. The *value* would be right and the
    // *type* would not: a synthetic carries only the name this module can give it, and
    // calling a null `coalesce_test_A` an `object` is a wrong answer rather than a missing
    // one. `test_null ?? test_null` is the binder's (`binder::coalesce`, §12.12, 2026-10-24),
    // which types the null as the operator's result type.
    if values::is_null_reference(value) {
        return None;
    }
    parse_primitive(&described.value, &described.type_name)
}

/// A key a collection view can look up (`values::view_lookup`, 2026-10-25), from an
/// evaluated indexer argument and whether it was written as a constant. `None` for a value
/// that is not an integral, `char`, `bool` or non-null `string`, which the view does not
/// answer.
pub(super) fn view_key(value: CsValue, constant: bool) -> Option<crate::collections::KeyArg> {
    use crate::collections::{Integral, KeyArg};
    let integral = |value: i128, ty: Integral| Some(KeyArg::Integral { value, ty, constant });
    match value {
        CsValue::SByte(v) => integral(v.into(), Integral::SByte),
        CsValue::Byte(v) => integral(v.into(), Integral::Byte),
        CsValue::Short(v) => integral(v.into(), Integral::Short),
        CsValue::UShort(v) => integral(v.into(), Integral::UShort),
        CsValue::Int(v) => integral(v.into(), Integral::Int),
        CsValue::UInt(v) => integral(v.into(), Integral::UInt),
        CsValue::Long(v) => integral(v.into(), Integral::Long),
        CsValue::ULong(v) => integral(v.into(), Integral::ULong),
        CsValue::Char(c) => Some(KeyArg::Char(c)),
        CsValue::Bool(b) => Some(KeyArg::Bool(b)),
        CsValue::String(s) => Some(KeyArg::String(s)),
        _ => None,
    }
}

pub(super) fn parse_primitive(text: &str, type_name: &str) -> Option<CsValue> {
    Some(match type_name {
        "bool" => CsValue::Bool(text == "true"),
        // `50689 '영'`: the code point comes first, and it is the part that is a value.
        "char" => CsValue::Char(text.split(' ').next()?.parse().ok()?),
        "sbyte" => CsValue::SByte(text.parse().ok()?),
        "byte" => CsValue::Byte(text.parse().ok()?),
        "short" => CsValue::Short(text.parse().ok()?),
        "ushort" => CsValue::UShort(text.parse().ok()?),
        "int" => CsValue::Int(text.parse().ok()?),
        "uint" => CsValue::UInt(text.parse().ok()?),
        "long" => CsValue::Long(text.parse().ok()?),
        "ulong" => CsValue::ULong(text.parse().ok()?),
        "float" => CsValue::Float(parse_float(text)? as f32),
        "double" => CsValue::Double(parse_float(text)?),
        "decimal" => CsValue::Decimal(decimal::Decimal::parse(text).ok()?),
        _ => return None,
    })
}

fn parse_float(text: &str) -> Option<f64> {
    Some(match text {
        "NaN" => f64::NAN,
        "\u{221e}" => f64::INFINITY,
        "-\u{221e}" => f64::NEG_INFINITY,
        other => other.parse().ok()?,
    })
}

/// A computed primitive, rendered exactly as the value layer renders a read one.
///
/// This is not cosmetic. difftest fingerprints its entries on the text a debugger prints,
/// so `-intUnary` answering `7` where the local `intUnary` reads `-7` has to be the same
/// kind of `7` — same char form, same float shortest-round-trip, same quoting — or two
/// values that are equal would be recorded as a divergence.
pub(super) fn synthetic(value: &CsValue) -> Error {
    let (text, type_name) = match value {
        CsValue::Bool(b) => (b.to_string(), "bool"),
        CsValue::Char(c) => (values::char_text(*c), "char"),
        CsValue::SByte(v) => (v.to_string(), "sbyte"),
        CsValue::Byte(v) => (v.to_string(), "byte"),
        CsValue::Short(v) => (v.to_string(), "short"),
        CsValue::UShort(v) => (v.to_string(), "ushort"),
        CsValue::Int(v) => (v.to_string(), "int"),
        CsValue::UInt(v) => (v.to_string(), "uint"),
        CsValue::Long(v) => (v.to_string(), "long"),
        CsValue::ULong(v) => (v.to_string(), "ulong"),
        CsValue::Float(v) => (values::float_text(f64::from(*v), true), "float"),
        CsValue::Double(v) => (values::float_text(*v, false), "double"),
        CsValue::Decimal(d) => (d.to_string(), "decimal"),
        CsValue::String(s) => (values::quote(s), "string"),
        CsValue::Null => ("null".to_string(), "object"),
    };
    Error::Synthetic { value: text, type_name: type_name.to_string() }
}

/// There is no way to conjure an `ICorDebugValue` for a computed integer without a
/// func-eval, so `Length` is answered as a synthetic: the caller renders it from the text
/// we hand back through a marker error the session turns into a plain result.
fn synthesize_int(n: i32, _frame: &FrameInfo, _modules: &Modules, _from: &ComPtr<ICorDebugValue>) -> Result<ComPtr<ICorDebugValue>> {
    Err(Error::Synthetic { value: n.to_string(), type_name: "int".into() })
}

/// A static member read by the Phase 1 walk: storage in the debuggee, or a `const`'s value.
enum StaticRead {
    Live(Resolved),
    Constant(CsValue),
    /// A static property whose getter computed its value (a string it built, a struct
    /// copy): carried as its marker error, so a member after it is read from it
    /// (`after_computed`) rather than the value standing in for the chain.
    Computed(Error),
}

/// What a leading dotted chain turned out to name.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum TypePrefix {
    /// A type -- the module that declares it, its TypeDef -- and the index of the first
    /// segment after it.
    Found { module: usize, td: u32, next: usize },
    /// The first segment names a type in more than one namespace one `using` scope brings
    /// in: C#'s CS0104, and the sentence is its.
    Ambiguous(String),
    /// The whole chain is a type with nothing left over, which is a different mistake from
    /// naming no type at all and gets its own sentence.
    WholeChainIsAType(String),
    None,
}

/// The type a leading dotted chain names, in C#'s lookup order: a type nested in the
/// frame's class or one enclosing it, a type in the frame's namespace or one of its
/// parents, then the chain read as `Namespace.Type` with any number of namespace segments
/// -- all in the frame's own module -- then the first segment through the `using`
/// directives in force at the frame (the PDB's import scopes, innermost first), then the
/// chain as a fully qualified name in any loaded module. Every segment after that which
/// names a nested type is taken as one; the first that does not is left for the caller,
/// which is the member or the method.
///
/// The last two steps were added 2026-10-04: until then a type in another assembly --
/// every framework type -- named no type at all, so `Math.Max(a, b)`, `String.Empty` and
/// `System.Math.Max(a, b)` all answered "The name ... does not exist".
///
/// Split out of [`type_static`] at M3 because a static *method* call needs exactly the same
/// question answered and nothing else — `VSCodeTestEvaluate.MethodCallTest1.Calc1()` walks
/// two namespace segments, a type and a method. It is one function rather than two so a
/// type that resolves for a field cannot fail to resolve for a call.
pub(super) fn type_prefix(chain: &[String], frame: &FrameInfo, modules: &Modules) -> Result<TypePrefix> {
    let Some(module_idx) = frame.module else { return Ok(TypePrefix::None) };
    let module = modules.get(module_idx).unwrap();
    let meta = &module.metadata;
    // A display's scope is its type's; a frame's, its method's class.
    let class = match &frame.scope {
        Some(scope) => scope.td,
        None => meta.method_props(frame.method_token)?.class,
    };

    // The frame's class, then each type enclosing it, outermost last.
    let enclosing = enclosing_types(meta, class);
    let namespaces = namespace_chain(meta, &enclosing);

    // (type token, index of the first segment after the type's name)
    let mut found: Option<(u32, usize)> = None;
    for scope in &enclosing {
        if let Some(td) = meta.find_type_def(&chain[0], *scope) {
            found = Some((td, 1));
            break;
        }
    }
    if found.is_none() {
        'outer: for ns in &namespaces {
            // `Type`, `Sub.Type`, `Sub.Sub.Type`, ... relative to this namespace; the last
            // segment is always left for the member.
            for end in 1..chain.len() {
                let name = chain[..end].join(".");
                let qualified = if ns.is_empty() { name } else { format!("{ns}.{name}") };
                if let Some(td) = meta.find_type_def(&qualified, 0) {
                    found = Some((td, end));
                    break 'outer;
                }
            }
        }
    }
    if found.is_none() {
        match imported_type_prefix(chain, frame, module, modules) {
            Ok(Some(hit)) => return Ok(hit),
            Ok(None) => {}
            Err(ambiguous) => return Ok(ambiguous),
        }
        // Fully qualified, in any loaded module: `System.Math`, `System.Collections.Generic
        // .List`1`. Longest first, so a nested type wins over its enclosing one.
        if let Some(hit) = (1..chain.len())
            .rev()
            .find_map(|end| modules.find_type(&chain[..end].join(".")).map(|(idx, _, td)| (idx, td, end)))
        {
            return Ok(TypePrefix::Found { module: hit.0, td: hit.1, next: hit.2 });
        }
    }
    let Some((mut td, mut next)) = found else {
        // The whole chain may name a type and nothing else (`Ns.Type`): say so rather than
        // blaming its first segment.
        for ns in &namespaces {
            let name = chain.join(".");
            let qualified = if ns.is_empty() { name } else { format!("{ns}.{name}") };
            if meta.find_type_def(&qualified, 0).is_some() {
                return Ok(TypePrefix::WholeChainIsAType(qualified));
            }
        }
        return Ok(TypePrefix::None);
    };
    while next + 1 < chain.len() {
        match meta.find_type_def(&chain[next], td) {
            Some(nested) => {
                td = nested;
                next += 1;
            }
            None => break,
        }
    }
    Ok(TypePrefix::Found { module: module_idx, td, next })
}

/// `class`, then each type enclosing it, outermost last.
fn enclosing_types(meta: &crate::metadata::Metadata, class: u32) -> Vec<u32> {
    let mut enclosing = vec![class];
    while let Some(outer) = meta.enclosing_type(*enclosing.last().unwrap()) {
        enclosing.push(outer);
    }
    enclosing
}

/// The namespace of the outermost of `enclosing`, then each namespace containing it, ending
/// with the global namespace (`""`).
fn namespace_chain(meta: &crate::metadata::Metadata, enclosing: &[u32]) -> Vec<String> {
    let outermost = enclosing.last().and_then(|td| meta.type_def_props(*td).ok()).map(|p| p.name).unwrap_or_default();
    let mut namespaces: Vec<String> = Vec::new();
    let mut ns = outermost.rsplit_once('.').map(|(ns, _)| ns.to_string()).unwrap_or_default();
    while !ns.is_empty() {
        namespaces.push(ns.clone());
        ns = ns.rsplit_once('.').map(|(p, _)| p.to_string()).unwrap_or_default();
    }
    namespaces.push(String::new());
    namespaces
}

/// The namespaces a frame's code is declared in, innermost first and ending with the global
/// namespace: its class's (a display's scope: its type's), then each containing one. Only
/// the global namespace where the frame has no module.
pub(super) fn frame_namespaces(frame: &FrameInfo, modules: &Modules) -> Vec<String> {
    let Some(module) = frame.module.and_then(|i| modules.get(i)) else { return vec![String::new()] };
    let meta = &module.metadata;
    let class = match &frame.scope {
        Some(scope) => scope.td,
        None => match meta.method_props(frame.method_token) {
            Ok(p) => p.class,
            Err(_) => return vec![String::new()],
        },
    };
    namespace_chain(meta, &enclosing_types(meta, class))
}

/// A type found for `chain[..next]` (full name `full`), extended through every following
/// segment that names a type nested in it, leaving at least one segment for the member.
fn nested_after(chain: &[String], mut next: usize, idx: usize, mut td: u32, mut full: String, modules: &Modules) -> TypePrefix {
    while next + 1 < chain.len() {
        let nested = format!("{full}.{}", chain[next]);
        match modules.find_type(&nested) {
            Some((i, _, t)) if i == idx => {
                td = t;
                full = nested;
                next += 1;
            }
            _ => break,
        }
    }
    TypePrefix::Found { module: idx, td, next }
}

/// The type an import names by a TypeDefOrRefOrSpec coded index into the frame module's own
/// metadata (`using static T;`, `using A = T;`), as the module that declares it and its
/// TypeDef. A TypeSpec -- a generic instantiation, `using static List<int>;` -- is `None`:
/// it needs its arguments built, and nothing asks for one yet.
fn imported_type(coded: u32, frame: &FrameInfo, module: &crate::module::Module, modules: &Modules) -> Option<(usize, u32)> {
    let row = coded >> 2;
    match coded & 3 {
        0 => Some((frame.module?, 0x0200_0000 | row)),
        1 => {
            let name = module.metadata.type_ref_full_name(0x0100_0000 | row).ok()?;
            modules.find_type(&name).map(|(idx, _, td)| (idx, td))
        }
        _ => None,
    }
}

/// The types `using static` brings into scope at the frame, innermost scope first, each as
/// its class: where a simple name the frame does not define -- `Max(3, 7)`, `PI` -- is looked
/// for next. C# merges a scope's `using static` members into one candidate set; this offers
/// them type by type, so two types of one scope that both declare the name are not
/// reported as ambiguous, the first found answers.
pub(super) fn static_imports(frame: &FrameInfo, modules: &Modules) -> Vec<(usize, u32, ComPtr<ICorDebugClass>)> {
    // A display's scope has no `using` in force (`frames::TypeScope`).
    if frame.scope.is_some() {
        return Vec::new();
    }
    let Some(module) = frame.module.and_then(|i| modules.get(i)) else { return Vec::new() };
    let Some(pdb) = &module.pdb else { return Vec::new() };
    let mut out = Vec::new();
    for scope in pdb.imports(frame.method_token) {
        for import in scope {
            let ppdb::Import::Type(coded) = import else { continue };
            let Some((idx, td)) = imported_type(*coded, frame, module, modules) else { continue };
            let Some(owner) = modules.get(idx) else { continue };
            if let Ok(class) = com_get!(owner.raw, GetClassFromToken => ICorDebugClass, td) {
                out.push((idx, td, class));
            }
        }
    }
    out
}

/// A static read's refusal, given the lead every other refusal carries: what was asked, and
/// which field of which type could not be read. `values` cannot add it -- the interpreter
/// reads statics through the same function and leads with its own description -- so the two
/// walks that read a named static directly add it here. Until 2026-10-04 `TimeSpan.Zero`
/// answered only "the runtime answered a bare E_FAIL, ..." naming neither.
pub(super) fn static_read_refused(expr: &str, owner: &str, member: &str, e: Error) -> Error {
    match e {
        Error::Unsupported(m) => Error::Unsupported(format!(
            "'{expr}' is not evaluated: reading the static '{}.{member}' failed: {m}",
            crate::types::strip_arity(owner)
        )),
        other => other,
    }
}

/// The first segment of `chain` through the `using` directives in force at the frame, then
/// any nested types after it. A `using` brings in a namespace's *types*, never its nested
/// namespaces, so only the first segment is looked up under it. Scope by scope, innermost
/// first; two namespaces of one scope that both supply the name are CS0104, and an inner
/// scope's hit hides an outer one's. A scope's aliases (`using SB = System.Text.
/// StringBuilder;`, `using IO = System.IO;`) are asked before its namespaces.
fn imported_type_prefix(
    chain: &[String],
    frame: &FrameInfo,
    module: &crate::module::Module,
    modules: &Modules,
) -> std::result::Result<Option<TypePrefix>, TypePrefix> {
    let Some(pdb) = &module.pdb else { return Ok(None) };
    if frame.scope.is_some() {
        return Ok(None);
    }
    for scope in pdb.imports(frame.method_token) {
        // An alias in this scope first: C# consults a scope's using-alias directives before
        // the types its using-namespace directives bring in.
        for import in scope {
            match import {
                ppdb::Import::AliasType { alias, target } if *alias == chain[0] => {
                    if let Some((idx, td)) = imported_type(*target, frame, module, modules) {
                        let Some(owner) = modules.get(idx) else { continue };
                        let full = owner.metadata.type_def_full_name(td).unwrap_or_default();
                        return Ok(Some(nested_after(chain, 1, idx, td, full, modules)));
                    }
                }
                // `using IO = System.IO;` then `IO.Path.Combine(...)`: the segment after
                // the alias is a type of that namespace.
                ppdb::Import::AliasNamespace { alias, namespace, .. } if *alias == chain[0] && chain.len() > 2 => {
                    let full = format!("{namespace}.{}", chain[1]);
                    if let Some((idx, _, td)) = modules.find_type(&full) {
                        return Ok(Some(nested_after(chain, 2, idx, td, full, modules)));
                    }
                }
                _ => {}
            }
        }
        let mut hits: Vec<(usize, u32, String)> = Vec::new();
        for import in scope {
            let namespace = match import {
                ppdb::Import::Namespace(ns) | ppdb::Import::AssemblyNamespace { namespace: ns, .. } => ns,
                _ => continue,
            };
            let full = format!("{namespace}.{}", chain[0]);
            if let Some((idx, _, td)) = modules.find_type(&full) {
                if !hits.iter().any(|(i, t, _)| *i == idx && *t == td) {
                    hits.push((idx, td, full));
                }
            }
        }
        match hits.len() {
            0 => continue,
            1 => {
                let (idx, td, full) = hits.remove(0);
                return Ok(Some(nested_after(chain, 1, idx, td, full, modules)));
            }
            _ => {
                let names: Vec<String> = hits.into_iter().map(|(_, _, n)| crate::types::strip_arity(&n).to_string()).collect();
                return Err(TypePrefix::Ambiguous(format!(
                    "'{}' is an ambiguous reference between '{}' and '{}'",
                    crate::types::strip_arity(&chain[0]),
                    names[0],
                    names[1]
                )));
            }
        }
    }
    Ok(None)
}

/// A leading dotted chain that names a non-generic type of the frame's module, then a
/// static member of it. C# lookup order for the first segment: a type nested in the
/// frame's class or one enclosing it, a type in the frame's namespace or one of its
/// parents, then the chain read as `Namespace.Type` (any number of namespace segments).
/// Every segment after the type that names a nested type is taken as one; the first that
/// does not is the member. Returns the member's value and how many chain segments were
/// used (type segments plus the member). Generic types need their arguments to make an
/// `ICorDebugType`; Phase 3.
fn type_static(chain: &[String], expr: &str, frame: &FrameInfo, modules: &Modules) -> Result<Option<(StaticRead, usize)>> {
    let (module_idx, td, next) = match type_prefix(chain, frame, modules)? {
        TypePrefix::Found { module, td, next } => (module, td, next),
        TypePrefix::WholeChainIsAType(qualified) => {
            return Err(Error::Message(format!("'{qualified}' is a type, which is not valid in the given context")))
        }
        TypePrefix::Ambiguous(sentence) => return Err(Error::Message(sentence)),
        TypePrefix::None => return Ok(None),
    };
    let module = modules.get(module_idx).unwrap();
    let meta = &module.metadata;
    let member = &chain[next];
    let class = com_get!(module.raw, GetClassFromToken => ICorDebugClass, td)?;
    let owner = || meta.type_def_full_name(td).unwrap_or_else(|_| chain[..next].join("."));
    if let Some(read) = values::static_of_class(&class, member, modules, Some(&frame.frame))
        .map_err(|e| static_read_refused(expr, &owner(), member, e))?
    {
        return Ok(Some((StaticRead::Live(read), next + 1)));
    }
    // A `const`: no storage, so the value is the metadata Constant row's (`Math.PI`).
    if let Some(constant) = binder::literal_field(meta, td, member)? {
        return Ok(Some((StaticRead::Constant(constant), next + 1)));
    }
    // M2: a static property is answered by interpreting its getter. A *method* of the same
    // name still refuses below, which is why this asks for the property specifically rather
    // than reusing `class_has_accessor`'s "property or method".
    if let Some(read) = getter::read_static(&class, member, modules, Some(&frame.frame)) {
        return match read {
            Ok(value) => Ok(Some((StaticRead::Live(Resolved { value, may_be_uninitialised: None }), next + 1))),
            Err(computed @ (Error::Synthetic { .. } | Error::Copy(_))) => Ok(Some((StaticRead::Computed(computed), next + 1))),
            Err(e) => Err(e),
        };
    }
    let type_name = meta.type_def_full_name(td).unwrap_or_else(|_| chain[..next].join("."));
    if values::class_has_accessor(&class, member, modules) {
        return Err(Error::Unsupported(format!(
            "'{type_name}.{member}' is not evaluated: it is a property or method, and those are Phase 3"
        )));
    }
    let is_instance_field = meta.enum_fields(td)?.into_iter().any(|fd| {
        meta.field_props(fd).map(|f| f.attrs & fdStatic == 0 && values::display_field_name(&f.name) == *member).unwrap_or(false)
    });
    if is_instance_field {
        return Err(Error::Message(format!(
            "An object reference is required for the non-static field, method, or property '{type_name}.{member}'"
        )));
    }
    Err(Error::Message(format!("'{type_name}' does not contain a definition for '{member}'")))
}

/// The value a simple name is implicitly read from: `Count`, where `this` has an instance
/// property of that name (declared or inherited) and no field, is `this.Count`, and is walked
/// exactly as that spelling is (the getter found as `getter::read_instance` finds it) -- so a
/// computed answer followed by more links (`Code.ToString()`) goes on through them. In a
/// display's scope (`frames::TypeScope`), and since 2026-11-01 in every frame with a `this`,
/// after C#'s first step: a local -- a pattern variable and the debugger's own pseudo-locals
/// included, all in `locals` -- of that name wins. Until then a frame's bare property was
/// refused ("it is a property or method, and those are Phase 3"), and an inherited one --
/// `Request` inside an ASP.NET controller, found on Jellyfin -- said the name did not exist.
/// `None` for a field, a static or a type name, which resolve as they always did.
pub(super) fn implicit_this(name: &str, locals: Option<&[(String, ComPtr<ICorDebugValue>)]>, frame: &FrameInfo, modules: &Modules) -> Option<ComPtr<ICorDebugValue>> {
    let this = match &frame.scope {
        Some(scope) => scope.this.clone(),
        None => {
            let locals = locals?;
            if name == "this" || locals.iter().any(|(n, _)| n == name) {
                return None;
            }
            locals.iter().find(|(n, _)| n == "this").map(|(_, v)| v.clone())?
        }
    };
    if values::member(&this, name, modules, Some(&frame.frame)).is_ok() {
        return None;
    }
    getter::has_instance_property(&this, name, modules).then_some(this)
}

/// An identifier that is not a local: a member of `this` (an instance field, or a static
/// through it), else a static field of the method's declaring class.
pub(super) fn resolve_bare_identifier(name: &str, locals: &[(String, ComPtr<ICorDebugValue>)], frame: &FrameInfo, modules: &Modules) -> Result<Resolved> {
    let not_found = || Error::Message(format!("The name '{name}' does not exist in the current context"));
    if let Some((_, this)) = locals.iter().find(|(n, _)| n == "this") {
        if let Ok(v) = values::member(this, name, modules, Some(&frame.frame)) {
            return Ok(Resolved { value: v, may_be_uninitialised: None });
        }
        // An instance property of `this`, declared or inherited, for a caller that wants the
        // value alone (an operand: `HResult + 1`). A chain never gets here with one: the
        // binder and the chain walk rewrite it as `this.Name` first (`implicit_this`), which
        // is what carries a computed answer on through the links after it -- returned from
        // here, an `Error::Synthetic` would be taken for the whole answer and drop them.
        if let Some(read) = getter::read_instance(this, name, modules, Some(&frame.frame)) {
            return read.map(|value| Resolved { value, may_be_uninitialised: None });
        }
    }
    if let Some(class) = frame.declaring_class() {
        if let Some(read) = values::static_of_class(&class, name, modules, Some(&frame.frame))? {
            return Ok(read);
        }
        if let Some(read) = getter::read_static(&class, name, modules, Some(&frame.frame)) {
            return read.map(|value| Resolved { value, may_be_uninitialised: None });
        }
        if values::class_has_accessor(&class, name, modules) {
            return Err(Error::Unsupported(format!(
                "'{name}' is not evaluated: it is a property or method, and those are Phase 3"
            )));
        }
    }
    // `using static System.Math;` then `PI`: a static of an imported type, after everything
    // the frame itself declares. A constant has no storage, so it comes back the way any
    // computed value does, as a synthetic.
    for (idx, td, class) in static_imports(frame, modules) {
        let owner = modules.get(idx).and_then(|m| m.metadata.type_def_full_name(td).ok()).unwrap_or_default();
        if let Some(read) = values::static_of_class(&class, name, modules, Some(&frame.frame))
            .map_err(|e| static_read_refused(name, &owner, name, e))?
        {
            return Ok(read);
        }
        if let Some(read) = getter::read_static(&class, name, modules, Some(&frame.frame)) {
            return read.map(|value| Resolved { value, may_be_uninitialised: None });
        }
        if let Some(constant) = modules.get(idx).map(|m| binder::literal_field(&m.metadata, td, name)).transpose()?.flatten() {
            return Err(synthetic(&constant));
        }
    }
    Err(not_found())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shape Phase 1 will walk, or the error it refuses with. No debuggee involved:
    /// this is the half of `evaluate` that decides *whether* an expression is answerable,
    /// and it is the half the M1 switch to `csharp-expr` could have changed silently.
    fn chain(text: &str) -> std::result::Result<(String, Vec<Step>), String> {
        let parsed = parse(text);
        match (parsed.expr.as_ref(), parsed.diagnostics.is_empty()) {
            (Some(tree), true) => phase1_chain(tree, text).map_err(|e| e.to_string()),
            _ => Err(unsupported(text).to_string()),
        }
    }

    fn member(name: &str) -> Step {
        Step::Member(name.to_string())
    }

    /// What `enableDebugConsoleAssignment` routes to `setExpression`: one simple assignment,
    /// split into its two sides as written; nothing else.
    #[test]
    fn a_top_level_simple_assignment_is_split_and_nothing_else_is() {
        let split = |t: &str| top_level_assignment(t).map(|(a, b)| (a, b));
        assert_eq!(split("x = 5"), Some(("x".into(), "5".into())));
        assert_eq!(split("  obj.Name   =  \"a = b\" "), Some(("obj.Name".into(), "\"a = b\"".into())));
        assert_eq!(split("numbers[1] = numbers[0] + 2"), Some(("numbers[1]".into(), "numbers[0] + 2".into())));
        for other in ["x == 5", "x += 1", "a = b = 5", "(x = 5) + 1", "f(x = 5)", "n => n = 1", "x =", "x", "x = = 5"] {
            assert_eq!(split(other), None, "{other}");
        }
    }

    #[test]
    fn a_chain_flattens_in_the_order_it_was_written() {
        assert_eq!(chain("a").unwrap(), ("a".into(), vec![]));
        assert_eq!(chain("a.b.c").unwrap(), ("a".into(), vec![member("b"), member("c")]));
        assert_eq!(
            chain("a.b[0].c").unwrap(),
            ("a".into(), vec![member("b"), Step::Index(vec![0]), member("c")])
        );
        assert_eq!(chain("g[1, 2]").unwrap(), ("g".into(), vec![Step::Index(vec![1, 2])]));
        assert_eq!(
            chain("a[0][1]").unwrap(),
            ("a".into(), vec![Step::Index(vec![0]), Step::Index(vec![1])])
        );
    }

    #[test]
    fn whitespace_and_a_verbatim_name_read_the_same_as_without() {
        assert_eq!(chain("a . b [ 0 ]").unwrap(), chain("a.b[0]").unwrap());
        assert_eq!(chain("@a.@b").unwrap(), ("a".into(), vec![member("b")]));
    }

    /// `this` is a keyword to the parser where the old hand-written tokenizer saw a plain
    /// identifier, and it has to keep reading as a root name: the corpus asks for `this`
    /// and `this.int_i`. A predefined type keyword no longer does -- `int.MaxValue` names a
    /// framework type, which is the binder's (`Root::Keyword`), not this walk's.
    #[test]
    fn this_roots_a_chain_and_a_type_keyword_does_not() {
        assert_eq!(chain("this").unwrap(), ("this".into(), vec![]));
        assert_eq!(chain("this.int_i").unwrap(), ("this".into(), vec![member("int_i")]));
        assert!(chain("int.MaxValue").is_err());
        assert!(chain("string.Empty").is_err());
    }

    #[test]
    fn everything_outside_phase_1_is_refused_with_the_one_sentence() {
        for text in [
            "a + 1",          // an operator
            "a.b()",          // a call
            "(int)a",         // a cast
            "a?.b",           // a null-conditional access
            "a?[0]",          // and its indexing form
            "a<int>.b",       // a generic name
            "a[i]",           // an index that is not a literal
            "a[-1]",          // nor a signed one
            "1",              // a bare literal is not a chain
            "\"text\"",
            "a = 1",          // an assignment
            "a.",             // and anything that does not parse at all
            "a[",
            "",
        ] {
            let error = chain(text).unwrap_err();
            assert!(
                error.contains("Phase 1 supports identifiers"),
                "{text:?} was refused with {error:?}"
            );
        }
    }

    /// Which parameter an argument names, the question the binder asks the scope before it
    /// evaluates an argument against the frame. Every node is looked into, a nested
    /// lambda's body included, and only a whole identifier counts.
    #[test]
    fn an_argument_names_a_parameter_only_as_a_whole_identifier() {
        let names = |text: &str, params: &[&str]| {
            let parsed = parse(text);
            mentions(parsed.expr.as_ref().unwrap(), params).map(str::to_string)
        };
        assert_eq!(names("p.Home.City", &["p"]), Some("p".into()));
        assert_eq!(names("1 + (b * 2)", &["a", "b"]), Some("b".into()));
        assert_eq!(names("$\"{b}\"", &["b"]), Some("b".into()));
        assert_eq!(names("t => t == p.Name", &["p"]), Some("p".into()));
        assert_eq!(names("people.TrueForAll(q => q.Age <= p.Age)", &["p"]), Some("p".into()));
        // A name that merely contains the parameter's spelling is not the parameter.
        assert_eq!(names("pp + p2 + x.p", &["p"]), None);
        assert_eq!(names("30", &["p"]), None);
    }

    /// The scope a nested lambda closes over: bindings pushed by an outer body are visible
    /// to an inner one, innermost first, only to an evaluation of the same text, and gone
    /// when the body that pushed them is done -- however it ends.
    #[test]
    fn the_lambda_scope_nests_by_text_and_unwinds() {
        let arg = |name: &str, n: i32| LambdaArg {
            name: name.to_string(),
            value: Some(CsValue::Int(n)),
            live: None,
            type_name: "int".into(),
            copy: None,
        };
        let seen = |text: &str| -> Vec<(String, Option<CsValue>)> {
            LambdaScope::visible(text).into_iter().map(|a| (a.name, a.value)).collect()
        };
        assert!(seen("expr").is_empty());
        {
            let _outer = LambdaScope::enter("expr", &[arg("p", 1)]);
            {
                let _inner = LambdaScope::enter("expr", &[arg("q", 2), arg("p", 3)]);
                assert_eq!(
                    seen("expr"),
                    vec![("q".into(), Some(CsValue::Int(2))), ("p".into(), Some(CsValue::Int(3))), ("p".into(), Some(CsValue::Int(1)))]
                );
                assert!(seen("other text").is_empty());
            }
            assert_eq!(seen("expr"), vec![("p".into(), Some(CsValue::Int(1)))]);
            let unwound = std::panic::catch_unwind(|| {
                let _failing = LambdaScope::enter("expr", &[arg("r", 4)]);
                panic!("a body that fails");
            });
            assert!(unwound.is_err());
            assert_eq!(seen("expr").len(), 1);
        }
        assert!(seen("expr").is_empty());
    }

    #[test]
    fn an_index_too_large_for_an_array_says_so_in_its_own_words() {
        let error = chain("a[99999999999999999999]").unwrap_err();
        assert_eq!(error, "'99999999999999999999' is not a valid index");
    }

    /// The whole point of the origin note: the sentence has to say the null *might* be an
    /// unrun initializer, never that it is. Nothing in ICorDebug can tell the two apart
    /// (`EVALUATOR.md` section 8 question 3), and a message that claimed it could would be
    /// a confident wrong answer in the one place this engine exists not to give one.
    #[test]
    fn the_unrun_initializer_sentence_hedges_because_the_runtime_cannot_be_asked() {
        let note = UninitialisedStatic { declaring: "Program".into(), field: "str".into() };
        let said = note.sentence();
        assert!(said.starts_with(values::NULL_REFERENCE), "{said}");
        assert!(said.contains("'str' is a static field of 'Program'"), "{said}");
        assert!(said.contains("may not have run yet"), "{said}");
        assert!(said.contains("nothing in ICorDebug tells the two apart"), "{said}");
        // One line, single spaced. A wrapped Rust literal that loses its continuation puts
        // the source's own indentation into a user's message, and the first draft did.
        assert!(said.lines().count() == 1 && !said.contains("  "), "{said:?}");
        for claim in ["has not run", "is uninitialised", "is uninitialized"] {
            assert!(!said.contains(claim), "the sentence claims {claim:?}: {said}");
        }
    }

    /// `explained` grows one message and leaves every other alone. A refusal that names a
    /// missing field is not about the null, and replacing it would lose what it said.
    #[test]
    fn only_a_bare_null_reference_grows_the_sentence() {
        let note = Some(UninitialisedStatic { declaring: "Program".into(), field: "str".into() });
        let grown = explained::<()>(Err(Error::Message(values::NULL_REFERENCE.into())), &note).unwrap_err();
        assert!(grown.to_string().contains("static constructor"), "{grown}");

        let other = "'Program' does not contain a definition for 'nope'";
        let left = explained::<()>(Err(Error::Message(other.into())), &note).unwrap_err();
        assert_eq!(left.to_string(), other);

        // And with no note, the null reference is exactly what it always was: the message
        // 1,100 recorded entries are fingerprinted on.
        let bare = explained::<()>(Err(Error::Message(values::NULL_REFERENCE.into())), &None).unwrap_err();
        assert_eq!(bare.to_string(), values::NULL_REFERENCE);
    }
}
