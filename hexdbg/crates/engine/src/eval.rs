//! The Phase 1 expression evaluator: identifiers, field access, array `Length` and
//! indexing by an integer literal. Nothing else — Phase 3 owns the real evaluator
//! (`hexdbg/EVALUATOR.md`) — and anything else is refused with a message that says so,
//! because `error: 0xADDR` is the failure `difftest/README.md` records as the worst one a
//! debugger can hand an agent.
//!
//! **Since M1 the parsing is `csharp-expr`'s**, the same parser breakpoint conditions use
//! and the one Phase 3 is being built on; a hand-written tokenizer that understood five
//! token kinds used to live here. Parsing and evaluating are now visibly different
//! questions, which is the point: the parser accepts the whole C# expression grammar, and
//! what it hands back that is not a chain of member accesses and integer indexes is
//! refused here, by name, as unfinished evaluator work rather than as a syntax error.

use csharp_expr::ast::{Expr, ExprKind, Literal};
use csharp_expr::parse;
use icordebug::*;

use crate::frames::{self, FrameInfo};
use crate::module::Modules;
use crate::values;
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
        // `int.MaxValue`: a predefined type name is a keyword to the parser, where the old
        // tokenizer saw a plain identifier and let the static-member lookup fail by name.
        // Keeping that path gives "The name 'int' does not exist in the current context"
        // rather than the Phase 1 sentence, which is what was recorded.
        ExprKind::PredefinedType(keyword) => Ok(keyword.text().to_string()),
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

fn unsupported(expr: &str) -> Error {
    Error::Unsupported(format!(
        "'{expr}' is not evaluated: Phase 1 supports identifiers, field access (a.b.c), array Length and \
         indexing by integers (a[0], g[1, 2]); properties, method calls, operators and literals are Phase 3"
    ))
}

/// Evaluate `expr` in the frame. The result is a live value handle, stop-scoped like every
/// other.
pub fn evaluate(expr: &str, frame: &FrameInfo, modules: &Modules) -> Result<ComPtr<ICorDebugValue>> {
    // A parse failure and an expression outside Phase 1 get the same answer, deliberately:
    // both mean "not evaluated", and the parser's own diagnostic ("expected an expression,
    // found ')'") would be a worse thing to tell a user than the sentence that says what
    // this evaluator does support. The diagnostics become useful at M2, when the evaluator
    // can act on most of what the parser accepts.
    let parsed = parse(expr);
    let (Some(tree), true) = (parsed.expr.as_ref(), parsed.diagnostics.is_empty()) else {
        return Err(unsupported(expr));
    };
    let (name, steps) = phase1_chain(tree, expr)?;

    let locals = frames::locals(frame, modules)?;
    let raw_frame = Some(&frame.frame);
    let mut skip = 0usize;
    let mut current = match locals.iter().find(|(n, _)| *n == name) {
        Some((_, v)) => v.clone(),
        None => match resolve_bare_identifier(&name, &locals, frame, modules) {
            Ok(v) => v,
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
                match type_static(&chain, frame, modules)? {
                    Some((v, used)) => {
                        // `used` chain segments were the type and its member; the rest are
                        // ordinary member accesses and are walked below.
                        skip = used - 1;
                        v
                    }
                    None => return Err(not_found),
                }
            }
        },
    };

    for step in steps.into_iter().skip(skip) {
        match step {
            Step::Member(member) => {
                if member == "Length" {
                    if let Some(n) = values::array_length(&current)? {
                        return synthesize_int(n as i32, frame, modules, &current);
                    }
                }
                // `Count` is a property, so Phase 1 refuses it in general -- but a value
                // with a collection view has already read the number out of its fields, so
                // this one needs no func-eval (Phase 2, `collections.rs`).
                if member == "Count" {
                    if let Some(n) = values::view_count(&current, modules) {
                        return synthesize_int(n as i32, frame, modules, &current);
                    }
                }
                current = values::member(&current, &member, modules, raw_frame)?;
            }
            Step::Index(indices) => {
                current = if let [index] = indices[..] {
                    // A `List<T>` indexes by position, and the view knows where element i
                    // lives, so this needs no func-eval either. Only `List<T>`: a
                    // dictionary's `d[0]` is a lookup of the key 0 and the rest have no
                    // indexer, so those still refuse (`collections::indexes_by_position`).
                    match values::view_element(&current, index, modules)? {
                        Some(v) => v,
                        None => values::array_element(&current, index, modules)?,
                    }
                } else {
                    values::array_element_at(&current, &indices, modules)?
                };
            }
        }
    }
    Ok(current)
}

/// There is no way to conjure an `ICorDebugValue` for a computed integer without a
/// func-eval, so `Length` is answered as a synthetic: the caller renders it from the text
/// we hand back through a marker error the session turns into a plain result.
fn synthesize_int(n: i32, _frame: &FrameInfo, _modules: &Modules, _from: &ComPtr<ICorDebugValue>) -> Result<ComPtr<ICorDebugValue>> {
    Err(Error::Synthetic { value: n.to_string(), type_name: "int".into() })
}

/// A leading dotted chain that names a non-generic type of the frame's module, then a
/// static member of it. C# lookup order for the first segment: a type nested in the
/// frame's class or one enclosing it, a type in the frame's namespace or one of its
/// parents, then the chain read as `Namespace.Type` (any number of namespace segments).
/// Every segment after the type that names a nested type is taken as one; the first that
/// does not is the member. Returns the member's value and how many chain segments were
/// used (type segments plus the member). Generic types need their arguments to make an
/// `ICorDebugType`; Phase 3.
fn type_static(chain: &[String], frame: &FrameInfo, modules: &Modules) -> Result<Option<(ComPtr<ICorDebugValue>, usize)>> {
    let Some(module_idx) = frame.module else { return Ok(None) };
    let module = modules.get(module_idx).unwrap();
    let meta = &module.metadata;
    let props = meta.method_props(frame.method_token)?;

    // The frame's class, then each type enclosing it, outermost last.
    let mut enclosing = vec![props.class];
    while let Some(outer) = meta.enclosing_type(*enclosing.last().unwrap()) {
        enclosing.push(outer);
    }
    let outermost = meta.type_def_props(*enclosing.last().unwrap()).map(|p| p.name).unwrap_or_default();
    let mut namespaces: Vec<String> = Vec::new();
    let mut ns = outermost.rsplit_once('.').map(|(ns, _)| ns.to_string()).unwrap_or_default();
    while !ns.is_empty() {
        namespaces.push(ns.clone());
        ns = ns.rsplit_once('.').map(|(p, _)| p.to_string()).unwrap_or_default();
    }
    namespaces.push(String::new());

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
    let Some((mut td, mut next)) = found else {
        // The whole chain may name a type and nothing else (`Ns.Type`): say so rather than
        // blaming its first segment.
        for ns in &namespaces {
            let name = chain.join(".");
            let qualified = if ns.is_empty() { name } else { format!("{ns}.{name}") };
            if meta.find_type_def(&qualified, 0).is_some() {
                return Err(Error::Message(format!("'{qualified}' is a type, which is not valid in the given context")));
            }
        }
        return Ok(None);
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
    let member = &chain[next];
    let class = com_get!(module.raw, GetClassFromToken => ICorDebugClass, td)?;
    if let Some(v) = values::static_of_class(&class, member, modules, Some(&frame.frame))? {
        return Ok(Some((v, next + 1)));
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

/// An identifier that is not a local: a member of `this` (an instance field, or a static
/// through it), else a static field of the method's declaring class.
fn resolve_bare_identifier(name: &str, locals: &[(String, ComPtr<ICorDebugValue>)], frame: &FrameInfo, modules: &Modules) -> Result<ComPtr<ICorDebugValue>> {
    let not_found = || Error::Message(format!("The name '{name}' does not exist in the current context"));
    if let Some((_, this)) = locals.iter().find(|(n, _)| n == "this") {
        if let Ok(v) = values::member(this, name, modules, Some(&frame.frame)) {
            return Ok(v);
        }
    }
    if let Some(function) = &frame.function {
        if let Ok(class) = com_get!(function, GetClass => ICorDebugClass) {
            if let Some(v) = values::static_of_class(&class, name, modules, Some(&frame.frame))? {
                return Ok(v);
            }
            if values::class_has_accessor(&class, name, modules) {
                return Err(Error::Unsupported(format!(
                    "'{name}' is not evaluated: it is a property or method, and those are Phase 3"
                )));
            }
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

    /// `this` and `int` are keywords to the parser where the old hand-written tokenizer
    /// saw plain identifiers. Both have to keep reading as a root name: the corpus asks
    /// for `this` and `this.int_i`, and `int.MaxValue` has to fail by *name* the way it
    /// used to rather than as a Phase 1 refusal.
    #[test]
    fn a_keyword_that_used_to_be_an_identifier_still_roots_a_chain() {
        assert_eq!(chain("this").unwrap(), ("this".into(), vec![]));
        assert_eq!(chain("this.int_i").unwrap(), ("this".into(), vec![member("int_i")]));
        assert_eq!(chain("int.MaxValue").unwrap(), ("int".into(), vec![member("MaxValue")]));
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

    #[test]
    fn an_index_too_large_for_an_array_says_so_in_its_own_words() {
        let error = chain("a[99999999999999999999]").unwrap_err();
        assert_eq!(error, "'99999999999999999999' is not a valid index");
    }
}
