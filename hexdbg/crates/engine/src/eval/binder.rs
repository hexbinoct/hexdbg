//! M3: finding the method a call names, and running it.
//!
//! **Most of the engine a method call needs already existed.** `cil` runs a nested body,
//! dispatches a `callvirt` through [`Memory::virtual_target`], and routes a method with no
//! IL to `call_out`; `DebuggeeMemory` reads fields, elements, statics and bodies. A method
//! is a getter with arguments, and the interpreter does not know the difference. What was
//! missing is the *binder*: deciding which method `mcTest3.Calc2(4, 5, 6.0f)` means, which
//! is overload resolution and implicit conversions, and that is what this file is.
//!
//! **The corpus was written to catch a binder that guesses.** `MethodCallTest3` declares
//! `Calc2(int,int,int)`, `Calc2(int,int,float)` and `Calc2(float,float,float)`, and
//! `Program` declares `TestArrayArg(int[],int)` beside `TestArrayArg(test_array[],int)`.
//! Every one of those is applicable to at least one of the calls the suite asks; picking
//! the first applicable would answer three of them wrongly and look right.
//!
//! **What M3a binds and what it hands to M3b, each refused by name rather than missing.**
//! A generic method, a method on a generic type, and an extension method all need the
//! instantiation machinery `EVALUATOR.md` §8 question 2 refuses to default, so they are
//! refused here with the reason. A `decimal` argument or receiver is a struct, and a struct
//! on the interpreter's stack is §8 question 1's copy, which arrives with `Value::Struct`.
//!
//! **A refusal and a throw are still different answers** (§8 question 4), and a null
//! receiver is a throw. Phase 1's response shape has nowhere to put one, so today it comes
//! back as a failure with the exception's own sentence; the vsdbg-shaped response is its
//! own item and re-opens the entries that record the difference.

use std::cmp::Ordering;

use csharp_expr::ast::{Expr, ExprKind, Literal};
use csharp_expr::span::Span;
use icordebug::*;

use super::primitive::{CsType, CsValue};
use super::{fold, memory::DebuggeeMemory, primitive, TypePrefix};
use crate::frames::{self, FrameInfo};
use crate::module::Modules;
use crate::types;
use crate::values;
use crate::{Error, Result};

const MD_STATIC: u32 = 0x0010;

// =========================================================================================
// The shape: a chain that contains a call
// =========================================================================================

/// One link of a chain, after the root.
#[derive(Debug, Clone)]
enum Link {
    Member { name: String, null_conditional: bool },
    Index(Vec<u32>),
    Call { name: String, args: Vec<Expr>, null_conditional: bool, span: Span },
}

/// What the chain hangs off.
#[derive(Debug, Clone)]
enum Root {
    /// `a`, `this`, `int` — resolved exactly as the Phase 1 walk resolves them.
    Name(String),
    /// `7.ToString()`, `"string".ToString()`: a literal receiver, which the corpus asks for
    /// in four spellings and which folds in our own process.
    Literal(Literal),
    /// `Calc1()`, `stGetInt(111)`: the call *is* the root, so the method is looked up in
    /// the frame's own class rather than on a receiver.
    BareCall { name: String, args: Vec<Expr>, span: Span },
}

struct Chain {
    root: Root,
    links: Vec<Link>,
}

/// Read the expression as a chain containing at least one call, or hand back.
///
/// This runs *after* the Phase 1 chain walk has refused, never before it, for the same
/// reason M1b's fold does: a chain with no call in it must keep coming back as a live
/// value that expands.
fn chain_of(expr: &Expr) -> Option<Chain> {
    let mut links = Vec::new();
    let root = walk(expr, &mut links)?;
    links.reverse();
    // No call anywhere means this is Phase 1's shape and Phase 1 already had its turn.
    let has_call = matches!(root, Root::BareCall { .. })
        || links.iter().any(|l| matches!(l, Link::Call { .. }));
    has_call.then_some(Chain { root, links })
}

fn walk(expr: &Expr, links: &mut Vec<Link>) -> Option<Root> {
    match &expr.kind {
        ExprKind::Ident { name, type_args } if type_args.is_empty() => Some(Root::Name(name.clone())),
        ExprKind::This => Some(Root::Name("this".to_string())),
        ExprKind::PredefinedType(k) => Some(Root::Name(k.text().to_string())),
        ExprKind::Literal(lit) => Some(Root::Literal(lit.clone())),
        ExprKind::Paren(inner) => walk(inner, links),
        ExprKind::Member { receiver, name, type_args, null_conditional } if type_args.is_empty() => {
            links.push(Link::Member { name: name.clone(), null_conditional: *null_conditional });
            walk(receiver, links)
        }
        ExprKind::Index { receiver, args, null_conditional: false } if !args.is_empty() => {
            let mut indices = Vec::with_capacity(args.len());
            for arg in args {
                let ExprKind::Literal(Literal::Int { value, .. }) = &arg.kind else { return None };
                indices.push(u32::try_from(*value).ok()?);
            }
            links.push(Link::Index(indices));
            walk(receiver, links)
        }
        ExprKind::Invoke { callee, args } => {
            // A named argument or a `ref`/`out` modifier changes which parameter an
            // argument binds to; nothing in the corpus uses either, and accepting one
            // silently would bind positionally and answer confidently.
            if args.iter().any(|a| a.name.is_some() || a.modifier.is_some()) {
                return None;
            }
            let values: Vec<Expr> = args.iter().map(|a| a.value.clone()).collect();
            match &callee.kind {
                ExprKind::Member { receiver, name, type_args, null_conditional } if type_args.is_empty() => {
                    links.push(Link::Call {
                        name: name.clone(),
                        args: values,
                        null_conditional: *null_conditional,
                        span: expr.span,
                    });
                    walk(receiver, links)
                }
                ExprKind::Ident { name, type_args } if type_args.is_empty() => {
                    Some(Root::BareCall { name: name.clone(), args: values, span: expr.span })
                }
                _ => None,
            }
        }
        _ => None,
    }
}

// =========================================================================================
// What the walk carries
// =========================================================================================

/// The value in hand partway along a chain.
///
/// Phase 1's walk carried one thing, a live `ICorDebugValue`. A call can hand back
/// something that has no live value at all — an `int` the interpreter computed, a string we
/// built — so the walk has to carry both, and say which. The distinction is not cosmetic:
/// only `Live` expands in a variables tree, which is the same reason M2a tries a field
/// before a getter.
enum Carried {
    Live(ComPtr<ICorDebugValue>),
    Computed(CsValue),
    /// A method that returned nothing. C#'s own `void`, and the end of a chain.
    Void,
}

// =========================================================================================
// The entry point
// =========================================================================================

/// Evaluate an expression that contains a call, or hand back `None` so the caller can go
/// on to the fold.
pub fn evaluate(
    tree: &Expr,
    source: &str,
    frame: &FrameInfo,
    modules: &Modules,
) -> Option<Result<ComPtr<ICorDebugValue>>> {
    let chain = chain_of(tree)?;
    Some(run_chain(chain, source, frame, modules))
}

/// The same, for the fold's leaves: a call inside `a.ToString() ?? b` has to come back as
/// a C# value rather than as a rendered one, or the `??` has nothing to work with.
pub fn evaluate_as_value(
    tree: &Expr,
    source: &str,
    frame: &FrameInfo,
    modules: &Modules,
) -> Option<Result<CsValue>> {
    let chain = chain_of(tree)?;
    Some(match walk_chain(chain, source, frame, modules) {
        Ok(Carried::Computed(v)) => Ok(v),
        Ok(Carried::Live(v)) => match super::primitive_of(&v, modules, frame) {
            Some(cs) => Ok(cs),
            None => Err(Error::Unsupported(String::new())),
        },
        Ok(Carried::Void) => Err(Error::Message(
            "an expression that returns no value cannot be an operand".to_string(),
        )),
        Err(e) => Err(e),
    })
}

fn run_chain(chain: Chain, source: &str, frame: &FrameInfo, modules: &Modules) -> Result<ComPtr<ICorDebugValue>> {
    match walk_chain(chain, source, frame, modules)? {
        Carried::Live(v) => Ok(v),
        Carried::Computed(v) => Err(super::synthetic(&v)),
        // The wording is Visual Studio's and both oracles', which matters here for the
        // reason it always does: a client shows this string to a person.
        Carried::Void => Err(Error::Synthetic {
            value: "Expression has been evaluated and has no value".to_string(),
            type_name: "void".to_string(),
        }),
    }
}

// =========================================================================================
// Walking the chain
// =========================================================================================

fn walk_chain(chain: Chain, source: &str, frame: &FrameInfo, modules: &Modules) -> Result<Carried> {
    let locals = frames::locals(frame, modules)?;
    let current = match &chain.root {
        Root::Literal(lit) => Carried::Computed(
            primitive::literal(lit).map_err(|e| Error::Message(e.message()))?,
        ),
        // `Calc1()`, `stGetInt(111)`: looked up in the frame's own class, instance methods
        // through `this` and static ones without.
        Root::BareCall { name, args, span } => {
            let receiver = locals.iter().find(|(n, _)| n == "this").map(|(_, v)| v.clone());
            let quoted = span.slice(source).unwrap_or(name);
            // **The frame's own class, then each type enclosing it.** C# resolves a bare
            // name in the lexically enclosing scopes, and in a debugger that is not a
            // refinement: an async method's frame belongs to `Program.<FuncAsync>d__6` and
            // a lambda's to `Program.<>c__DisplayClass7_0`, compiler-generated types
            // nested in the class the user actually wrote. Looking only at the frame's own
            // class reports that `test_funct1()` does not exist, naming a type the user
            // has never seen. `type_static` has walked these scopes for static *fields*
            // since Phase 1; this is the same walk for methods.
            let mut last = None;
            for class in enclosing_classes(frame, modules) {
                match call_on_class(
                    &class,
                    Receiver::Implicit(receiver.clone()),
                    name,
                    args,
                    quoted,
                    source,
                    frame,
                    modules,
                ) {
                    // "No such method" is the only failure worth trying an outer scope
                    // for. Anything else -- a bad argument, an overload we cannot bind --
                    // is about the method we *found*, and re-reporting it from an outer
                    // class would name the wrong type.
                    Err(Error::Message(m)) if m.contains("does not contain a definition") => {
                        last.get_or_insert(Error::Message(m));
                    }
                    other => return other,
                }
            }
            return Err(last.unwrap_or_else(|| {
                Error::Message(format!("The name '{name}' does not exist in the current context"))
            }));
        }
        Root::Name(name) => match locals.iter().find(|(n, _)| *n == *name) {
            Some((_, v)) => Carried::Live(v.clone()),
            None => match super::resolve_bare_identifier(name, &locals, frame, modules) {
                Ok(v) => Carried::Live(v),
                Err(not_found) => {
                    // `Ns.Type.Method(...)`: the leading dotted segments name a type and
                    // the next one is a static method of it. Exactly the question
                    // `type_prefix` answers for a static *field*.
                    let mut names = vec![name.clone()];
                    for link in &chain.links {
                        match link {
                            Link::Member { name, .. } => names.push(name.clone()),
                            Link::Call { name, .. } => {
                                names.push(name.clone());
                                break;
                            }
                            Link::Index(_) => break,
                        }
                    }
                    if names.len() < 2 {
                        return Err(not_found);
                    }
                    match super::type_prefix(&names, frame, modules)? {
                        TypePrefix::Found { td, next } => {
                            let Some(module) = frame.module.and_then(|i| modules.get(i)) else { return Err(not_found) };
                            let class = com_get!(module.raw, GetClassFromToken => ICorDebugClass, td)?;
                            // Everything up to and including the type is consumed; the link
                            // at `next - 1` is the static member the chain names next. It is
                            // a *member* as often as a method — `MethodCallTest2.member1
                            // .Calc2()` names a static field and then calls through it —
                            // and reading only the call shape refused two of those.
                            let start = next - 1;
                            let first = match chain.links.get(start) {
                                Some(Link::Call { name, args, span, .. }) => {
                                    let quoted = span.slice(source).unwrap_or(name);
                                    call_on_class(&class, Receiver::None, name, args, quoted, source, frame, modules)?
                                }
                                Some(Link::Member { name, .. }) => {
                                    match values::static_of_class(&class, name, modules, Some(&frame.frame))? {
                                        Some(v) => Carried::Live(v),
                                        None => match super::getter::read_static(&class, name, modules, Some(&frame.frame)) {
                                            Some(read) => Carried::Live(read?),
                                            None => return Err(not_found),
                                        },
                                    }
                                }
                                _ => return Err(not_found),
                            };
                            let rest: Vec<Link> = chain.links[start + 1..].to_vec();
                            return continue_chain(first, rest, source, frame, modules);
                        }
                        _ => return Err(not_found),
                    }
                }
            },
        },
    };

    continue_chain(current, chain.links, source, frame, modules)
}

fn continue_chain(
    mut current: Carried,
    links: Vec<Link>,
    source: &str,
    frame: &FrameInfo,
    modules: &Modules,
) -> Result<Carried> {
    let raw_frame = Some(&frame.frame);
    for link in links {
        match link {
            Link::Member { name, null_conditional } => {
                let Carried::Live(value) = &current else {
                    return Err(Error::Unsupported(format!(
                        "'{name}' is read from a computed value, and only a live value has members"
                    )));
                };
                if null_conditional && values::is_null_reference(value) {
                    return Ok(Carried::Computed(CsValue::Null));
                }
                if name == "Length" {
                    if let Some(n) = values::array_length(value)? {
                        current = Carried::Computed(CsValue::Int(n as i32));
                        continue;
                    }
                }
                if name == "Count" {
                    if let Some(n) = values::view_count(value, modules) {
                        current = Carried::Computed(CsValue::Int(n as i32));
                        continue;
                    }
                }
                current = match values::member(value, &name, modules, raw_frame) {
                    Ok(v) => Carried::Live(v),
                    Err(no_field) => match super::getter::read_instance(value, &name, modules, raw_frame) {
                        Some(Ok(v)) => Carried::Live(v),
                        Some(Err(Error::Synthetic { value, type_name })) => {
                            match super::parse_primitive(&value, &type_name) {
                                Some(cs) => Carried::Computed(cs),
                                None => return Err(Error::Synthetic { value, type_name }),
                            }
                        }
                        Some(Err(e)) => return Err(e),
                        None => return Err(no_field),
                    },
                };
            }
            Link::Index(indices) => {
                let Carried::Live(value) = &current else {
                    return Err(Error::Unsupported(
                        "a computed value cannot be indexed".to_string(),
                    ));
                };
                current = Carried::Live(if let [index] = indices[..] {
                    match values::view_element(value, index, modules)? {
                        Some(v) => v,
                        None => values::array_element(value, index, modules)?,
                    }
                } else {
                    values::array_element_at(value, &indices, modules)?
                });
            }
            Link::Call { name, args, null_conditional, span } => {
                let quoted = span.slice(source).unwrap_or(&name);
                // **A primitive receiver has no class to dispatch on.** `GetClass` on an
                // `int`'s `ICorDebugType` fails with `CORDBG_E_CLASS_NOT_LOADED`, which is
                // the runtime saying there is no such thing rather than a transient
                // failure, and `intToString.ToString()` is twelve of these in one scenario.
                // Reading it as a computed value routes it to the intrinsic, and is also
                // what answers `decimalToString.ToString()`, whose receiver is a struct the
                // interpreter's stack cannot hold at all.
                if let Carried::Live(value) = &current {
                    if !values::is_null_reference(value) {
                        match super::primitive_of(value, modules, frame) {
                            // **A `string` is not one of these**, though `primitive_of`
                            // reports it as a C# primitive: it is a real object with a real
                            // class, and routing it here cost `s.WordCount(...)` its "no
                            // such method" message and replaced it with a sentence about
                            // computed receivers. Only a value type has no class to
                            // dispatch on.
                            Some(CsValue::String(_)) | None => {}
                            Some(cs) => current = Carried::Computed(cs),
                        }
                    }
                }
                current = match &current {
                    Carried::Live(value) => {
                        if values::is_null_reference(value) {
                            if null_conditional {
                                return Ok(Carried::Computed(CsValue::Null));
                            }
                            return Err(Error::Message(
                                "Object reference not set to an instance of an object.".to_string(),
                            ));
                        }
                        let peeled = values::peel(value)?;
                        let class = com_get!(peeled.ty, GetClass => ICorDebugClass)?;
                        call_on_class(
                            &class,
                            Receiver::Instance(value.clone()),
                            &name,
                            &args,
                            quoted,
                            source,
                            frame,
                            modules,
                        )?
                    }
                    // `7.ToString()`, and `Calc2().ToString()` on the int a call just
                    // returned: there is no object in the debuggee to dispatch on, so only
                    // an intrinsic can answer, and it answers from the value we hold.
                    Carried::Computed(value) => {
                        if matches!(value, CsValue::Null) {
                            if null_conditional {
                                return Ok(Carried::Computed(CsValue::Null));
                            }
                            return Err(Error::Message(
                                "Object reference not set to an instance of an object.".to_string(),
                            ));
                        }
                        match (name.as_str(), args.is_empty()) {
                            ("ToString", true) => match super::intrinsic::primitive_to_string(value) {
                                Some(text) => Carried::Computed(CsValue::String(text)),
                                None => {
                                    return Err(Error::Message(
                                        "Object reference not set to an instance of an object.".to_string(),
                                    ))
                                }
                            },
                            _ => {
                                return Err(Error::Unsupported(format!(
                                    "'{quoted}' is not evaluated: '{name}' would have to run against a \
                                     computed {}, and only ToString() is answered without the debuggee",
                                    value.ty().name()
                                )))
                            }
                        }
                    }
                    Carried::Void => {
                        return Err(Error::Message(format!(
                            "'{quoted}' is not evaluated: the receiver returns no value"
                        )))
                    }
                };
            }
        }
    }
    Ok(current)
}

// =========================================================================================
// Binding one call
// =========================================================================================

/// How the call named its receiver, which C# treats as three different situations.
enum Receiver {
    /// `x.M()`: written by the user, so a static `M` is CS0176.
    Instance(ComPtr<ICorDebugValue>),
    /// `M()` inside an instance method: `this` is available and a static `M` is fine.
    Implicit(Option<ComPtr<ICorDebugValue>>),
    /// `T.M()`: no instance at all, so a non-static `M` is CS0120.
    None,
}

impl Receiver {
    fn into_value(self) -> Option<ComPtr<ICorDebugValue>> {
        match self {
            Receiver::Instance(v) => Some(v),
            Receiver::Implicit(v) => v,
            Receiver::None => None,
        }
    }
}

/// A method the binder is considering.
struct Candidate {
    module_idx: usize,
    token: u32,
    is_static: bool,
    /// Parameter types as C# names — the one vocabulary shared with an argument's
    /// `describe`d type and with `CsType::name`.
    params: Vec<String>,
    declaring: String,
    /// Set when the candidate cannot be *called* even though it is the right name, so the
    /// refusal can say which of M3's parts is missing rather than "no such method".
    blocked: Option<String>,
}

/// One evaluated argument, with everything overload resolution needs to ask about it.
struct Arg {
    /// The C# name of its type: `int`, `string`, `int[]`, `VSCodeTestEvaluate.MyClass`.
    type_name: String,
    /// Its type and every base type, so a parameter declared at a base type is applicable.
    assignable_to: Vec<String>,
    value: Carried,
    /// Whether the argument was written as a constant, which §10.2.11 makes the difference
    /// between `Calc(1)` reaching a `byte` parameter and not.
    constant: bool,
}

#[allow(clippy::too_many_arguments)]
fn call_on_class(
    class: &ComPtr<ICorDebugClass>,
    receiver: Receiver,
    name: &str,
    arg_exprs: &[Expr],
    quoted: &str,
    source: &str,
    frame: &FrameInfo,
    modules: &Modules,
) -> Result<Carried> {
    let lead = format!("'{quoted}' is not evaluated: ");

    let candidates = candidates_on_class(class, name, modules);
    if candidates.is_empty() {
        // **The name the message uses comes from the receiver where there is one.** A class
        // alone cannot say `List<int>`: its `ICorDebugClass` is the open type and only the
        // value's `ICorDebugType` carries the arguments, so asking the class gives
        // `System.Collections.Generic.List` and tells the reader less than they had.
        let declaring = match &receiver {
            Receiver::Instance(v) | Receiver::Implicit(Some(v)) => values::describe(v, modules, Some(&frame.frame))
                .map(|d| d.type_name)
                .unwrap_or_else(|_| class_display_name(class, modules)),
            _ => class_display_name(class, modules),
        };
        // C#'s own CS1061, extension-method clause included. That clause is the whole of
        // what `lists.ElementAt(0)` and `s.WordCount(1)` are waiting for: an extension
        // method is a static method of some other class entirely, found by scanning every
        // `[Extension]` type in scope, and M3b owns that scan. Saying only "no definition"
        // would be true of the type and misleading about the language.
        return Err(Error::Message(match receiver {
            Receiver::None => format!("'{declaring}' does not contain a definition for '{name}'"),
            _ => format!(
                "'{declaring}' does not contain a definition for '{name}' and no accessible extension method '{name}' accepting a first argument of type '{declaring}' could be found"
            ),
        }));
    }

    // The arguments first, because applicability is a question about them and because an
    // argument that cannot be evaluated is a better thing to report than an overload set.
    let mut args = Vec::with_capacity(arg_exprs.len());
    for expr in arg_exprs {
        args.push(argument(expr, source, frame, modules).map_err(|e| match e {
            Error::Unsupported(m) if m.is_empty() => Error::Unsupported(format!(
                "{lead}its argument '{}' is not evaluated",
                expr.span.slice(source).unwrap_or_default()
            )),
            other => other,
        })?);
    }

    let chosen = resolve_overload(&candidates, &args, name, &lead)?;
    if let Some(why) = &chosen.blocked {
        return Err(Error::Unsupported(format!("{lead}{why}")));
    }
    // **A static method is not reachable through an instance** (CS0176), and `this.Calc1()`
    // in the corpus is exactly that: `Calc1` is static on `test_this_t`, netcoredbg refuses
    // it, and the first version of this binder answered 15. The distinction the check needs
    // is not "is there a receiver" but "did the user write one": a bare `Calc1()` inside an
    // instance method has `this` to hand and is still a static call.
    match (chosen.is_static, &receiver) {
        (true, Receiver::Instance(_)) => {
            return Err(Error::Message(format!(
                "Member '{}.{name}()' cannot be accessed with an instance reference; qualify it with a type name instead",
                chosen.declaring
            )))
        }
        (false, Receiver::None | Receiver::Implicit(None)) => {
            return Err(Error::Message(format!(
                // C#'s CS0120 verbatim, parentheses included: the member is a method and
                // the compiler's own message says so by spelling it as a call.
                "An object reference is required for the non-static field, method, or property '{}.{name}()'",
                chosen.declaring
            )))
        }
        _ => {}
    }

    run_call(chosen, receiver.into_value(), args, &lead, frame, modules)
}

/// Every method of this type or a base of it under `name`.
///
/// The walk is most-derived first and a signature already seen is not collected again, so
/// an `override` hides the declaration it overrides and C#'s `new` hides the method it
/// shadows — both of which would otherwise show up as a spurious ambiguity between two
/// identical parameter lists.
fn candidates_on_class(class: &ComPtr<ICorDebugClass>, name: &str, modules: &Modules) -> Vec<Candidate> {
    let mut out: Vec<Candidate> = Vec::new();
    let mut class = class.clone();
    loop {
        let Ok((module, td)) = modules.for_class(&class) else { return out };
        let Some(module_idx) = modules.iter().find(|(_, m)| std::ptr::eq(*m, module)).map(|(i, _)| i) else {
            return out;
        };
        let declaring = module.metadata.type_def_full_name(td).unwrap_or_default();
        let type_generics = module.metadata.generic_param_names(td).unwrap_or_default();
        for md in module.metadata.enum_methods(td).unwrap_or_default() {
            let Ok(props) = module.metadata.method_props(md) else { continue };
            if props.name != name {
                continue;
            }
            let params = types::method_param_types(&module.metadata, &props.signature, &type_generics, &[]);
            if out.iter().any(|c| c.params == params) {
                continue;
            }
            // Everything M3a does not bind is collected and *blocked* rather than dropped,
            // so the refusal names the missing machinery instead of claiming the method
            // does not exist.
            let blocked = if props.signature.first().is_some_and(|c| c & 0x10 != 0) {
                Some(format!(
                    "'{declaring}.{name}' is a generic method, and a method instantiation is M3b"
                ))
            } else if !type_generics.is_empty() {
                Some(format!(
                    "'{declaring}.{name}' is declared by a generic type, and running a body needs its type arguments (M3b)"
                ))
            } else {
                None
            };
            out.push(Candidate {
                module_idx,
                token: md,
                is_static: props.attrs & MD_STATIC != 0,
                params,
                declaring: declaring.clone(),
                blocked,
            });
        }
        let Ok(props) = module.metadata.type_def_props(td) else { return out };
        // **The base may be in another assembly**, and every user class's is: `class Foo`
        // extends `System.Object`, a TypeRef into CoreLib. Stopping at a TypeRef is what
        // made `ToString()` on a plain object report that the type "does not contain a
        // definition for 'ToString'" -- a false statement about a method every type has.
        let base = match props.extends >> 24 {
            0x02 if props.extends & 0x00ff_ffff != 0 => {
                com_get!(module.raw, GetClassFromToken => ICorDebugClass, props.extends).ok()
            }
            0x01 => module
                .metadata
                .type_ref_full_name(props.extends)
                .ok()
                .and_then(|name| modules.find_type(&name))
                .and_then(|(_, m, td)| com_get!(m.raw, GetClassFromToken => ICorDebugClass, td).ok()),
            // A TypeSpec base is a generic instantiation, which M3b owns. Stopping here
            // loses the base's methods and says so by finding fewer candidates, rather
            // than running one under no instantiation.
            _ => None,
        };
        match base {
            Some(base) => class = base,
            None => return out,
        }
    }
}

/// C# 12.6.4: the applicable candidates, then the best of them.
fn resolve_overload<'a>(
    candidates: &'a [Candidate],
    args: &[Arg],
    name: &str,
    lead: &str,
) -> Result<&'a Candidate> {
    let applicable: Vec<&Candidate> = candidates
        .iter()
        .filter(|c| c.params.len() == args.len())
        .filter(|c| c.params.iter().zip(args).all(|(p, a)| conversion(a, p).is_some()))
        .collect();

    match applicable.len() {
        0 => {
            // **A candidate this milestone cannot bind must be named, not counted out.**
            // A generic method's parameters render as `M0`, which no argument converts to,
            // so it drops out of `applicable` and the call reports "no overload takes
            // arguments of these types" -- true of the rendering and false about the
            // program. `nc-generic` is 261 entries of exactly this shape.
            let blocked = candidates
                .iter()
                .filter(|c| c.params.len() == args.len())
                .find_map(|c| c.blocked.as_ref())
                .or_else(|| candidates.iter().find_map(|c| c.blocked.as_ref()));
            if let Some(blocked) = blocked {
                return Err(Error::Unsupported(format!("{lead}{blocked}")));
            }
            // Two different mistakes, and C# has two different messages for them.
            if let Some(c) = candidates.iter().find(|c| c.params.len() == args.len()) {
                // CS1503, which names *which* argument and both types. "No overload takes
                // arguments of these types" is true and leaves the reader to work out
                // which one, from a list they cannot see.
                let (i, param) = c
                    .params
                    .iter()
                    .enumerate()
                    .find(|(i, p)| conversion(&args[*i], p).is_none())
                    .map(|(i, p)| (i + 1, p.clone()))
                    .unwrap_or((1, String::new()));
                Err(Error::Message(format!(
                    "{lead}argument {i}: cannot convert from '{}' to '{param}'",
                    args[i - 1].type_name
                )))
            } else {
                Err(Error::Message(format!(
                    "No overload for method '{name}' takes {} arguments",
                    args.len()
                )))
            }
        }
        1 => Ok(applicable[0]),
        _ => {
            // Better than every other, by C# 12.6.4.3: not worse on any argument, and
            // better on at least one.
            let best = (0..applicable.len()).find(|&i| {
                (0..applicable.len())
                    .all(|j| i == j || better(applicable[i], applicable[j], args) == Ordering::Less)
            }).map(|i| applicable[i]);
            match best {
                Some(c) => Ok(c),
                None => Err(Error::Message(format!(
                    "{lead}the call is ambiguous between {}",
                    applicable
                        .iter()
                        .map(|c| format!("'{}.{name}({})'", c.declaring, c.params.join(", ")))
                        .collect::<Vec<_>>()
                        .join(" and ")
                ))),
            }
        }
    }
}

/// How an argument reaches a parameter, or `None` when it does not reach it at all.
///
/// The rank is what betterness compares: an identity conversion beats every other, which
/// is the whole of what `Calc2(1, 2, 3)` needs to prefer `(int,int,int)` over
/// `(int,int,float)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Conversion {
    Identity,
    Implicit,
}

fn conversion(arg: &Arg, param: &str) -> Option<Conversion> {
    if arg.type_name == param {
        return Some(Conversion::Identity);
    }
    // A reference argument reaches a parameter declared at any of its base types, and
    // `object` takes anything that is a reference at all.
    if arg.assignable_to.iter().any(|t| t == param) {
        return Some(Conversion::Implicit);
    }
    // The `null` literal reaches any *reference* type, which includes `string` — the one
    // C# keyword type that is not a value type, and the one an "is it a known primitive?"
    // test gets wrong in exactly this place.
    if arg.type_name == "<null>" {
        return matches!(cs_type(param), None | Some(CsType::String)).then_some(Conversion::Implicit);
    }
    let (Some(from), Some(to)) = (cs_type(&arg.type_name), cs_type(param)) else {
        // Nothing else unknown converts: refusing here is what keeps an unrelated overload
        // out of the applicable set rather than letting it win by being first.
        return None;
    };
    if from == to {
        return Some(Conversion::Identity);
    }
    if primitive::implicit_numeric_conversion(from, to) {
        return Some(Conversion::Implicit);
    }
    // §10.2.11: a *constant* of type int reaches any integral parameter that holds it, so
    // `f((byte)1)`'s overload and `f(1)`'s need not be the same one.
    match &arg.value {
        Carried::Computed(v) if arg.constant => primitive::constant_converts(v, to).then_some(Conversion::Implicit),
        _ => None,
    }
}

/// Is `a` a better candidate than `b` for these arguments?
fn better(a: &Candidate, b: &Candidate, args: &[Arg]) -> Ordering {
    let mut any_better = false;
    for ((pa, pb), arg) in a.params.iter().zip(&b.params).zip(args) {
        let (ca, cb) = (conversion(arg, pa), conversion(arg, pb));
        match (ca, cb) {
            (Some(x), Some(y)) if x < y => any_better = true,
            (Some(x), Some(y)) if x > y => return Ordering::Greater,
            // Equal rank: C# 12.6.4.5's better conversion target, which is what separates
            // two implicit conversions from the same argument.
            (Some(_), Some(_)) => match (cs_type(pa), cs_type(pb)) {
                (Some(x), Some(y)) if x != y => {
                    let x_to_y = primitive::implicit_numeric_conversion(x, y);
                    let y_to_x = primitive::implicit_numeric_conversion(y, x);
                    if x_to_y && !y_to_x {
                        any_better = true;
                    } else if y_to_x && !x_to_y {
                        return Ordering::Greater;
                    }
                }
                _ => {}
            },
            _ => return Ordering::Greater,
        }
    }
    if any_better {
        Ordering::Less
    } else {
        Ordering::Equal
    }
}

/// The frame's declaring class and every type enclosing it, innermost first.
fn enclosing_classes(frame: &FrameInfo, modules: &Modules) -> Vec<ComPtr<ICorDebugClass>> {
    let mut out = Vec::new();
    let Some(function) = frame.function.as_ref() else { return out };
    let Ok(class) = com_get!(function, GetClass => ICorDebugClass) else { return out };
    let Ok((module, mut td)) = modules.for_class(&class) else { return vec![class] };
    out.push(class);
    while let Some(outer) = module.metadata.enclosing_type(td) {
        match com_get!(module.raw, GetClassFromToken => ICorDebugClass, outer) {
            Ok(c) => out.push(c),
            Err(_) => break,
        }
        td = outer;
    }
    out
}

/// A class's name as C# spells it, for a message a person reads. The metadata name is
/// `System.Collections.Generic.List`1`, backtick and arity included, which is the right
/// name in a token table and the wrong one in a watch window.
fn class_display_name(class: &ComPtr<ICorDebugClass>, modules: &Modules) -> String {
    if let Ok(class2) = class.cast::<ICorDebugClass2>() {
        if let Ok(ty) = com_get!(class2, GetParameterizedType => ICorDebugType, ELEMENT_TYPE_CLASS, 0, std::ptr::null_mut()) {
            if let Ok(name) = types::type_name(&ty, modules) {
                return name;
            }
        }
    }
    modules
        .for_class(class)
        .ok()
        .and_then(|(m, td)| m.metadata.type_def_full_name(td).ok())
        .map(|n| types::strip_arity(&n).to_string())
        .unwrap_or_default()
}

fn cs_type(name: &str) -> Option<CsType> {
    match name {
        "bool" => Some(CsType::Bool),
        "char" => Some(CsType::Char),
        "sbyte" => Some(CsType::SByte),
        "byte" => Some(CsType::Byte),
        "short" => Some(CsType::Short),
        "ushort" => Some(CsType::UShort),
        "int" => Some(CsType::Int),
        "uint" => Some(CsType::UInt),
        "long" => Some(CsType::Long),
        "ulong" => Some(CsType::ULong),
        "float" => Some(CsType::Float),
        "double" => Some(CsType::Double),
        "decimal" => Some(CsType::Decimal),
        "string" => Some(CsType::String),
        _ => None,
    }
}

// =========================================================================================
// Arguments
// =========================================================================================

fn argument(expr: &Expr, source: &str, frame: &FrameInfo, modules: &Modules) -> Result<Arg> {
    let text = expr.span.slice(source).unwrap_or_default();
    let constant = is_constant(expr);

    // A chain, exactly as Phase 1 walks one: a live value, which keeps a reference
    // argument a reference rather than a rendering of one.
    if let Ok(value) = super::evaluate_chain_public(expr, text, frame, modules) {
        let described = values::describe(&value, modules, Some(&frame.frame))?;
        let assignable = base_type_names(&value, modules);
        return Ok(Arg {
            type_name: described.type_name,
            assignable_to: assignable,
            value: Carried::Live(value),
            constant,
        });
    }
    // A call, then a primitive expression.
    if let Some(result) = evaluate_as_value(expr, source, frame, modules) {
        let value = result?;
        return Ok(Arg {
            type_name: value.ty().name().to_string(),
            assignable_to: Vec::new(),
            value: Carried::Computed(value),
            constant: false,
        });
    }
    let mut leaves = super::DebuggeeLeaves { text: source, frame, modules };
    match fold::fold(expr, &mut leaves) {
        Ok(operand) => Ok(Arg {
            type_name: operand.value.ty().name().to_string(),
            assignable_to: Vec::new(),
            value: Carried::Computed(operand.value),
            constant: operand.constant,
        }),
        Err(fold::FoldError::Prim(e)) => Err(Error::Message(e.message())),
        Err(fold::FoldError::Leaf(m)) => Err(Error::Message(m)),
        Err(fold::FoldError::NotPrimitive) => Err(Error::Unsupported(String::new())),
    }
}

/// Whether the expression is a C# *constant expression*, which §10.2.11 makes visible to
/// overload resolution. Literals and operators over literals are; anything read out of the
/// running program is not, however constant it looks.
fn is_constant(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Literal(_) => true,
        ExprKind::Paren(inner) | ExprKind::Unary { operand: inner, .. } => is_constant(inner),
        ExprKind::Binary { left, right, .. } => is_constant(left) && is_constant(right),
        _ => false,
    }
}

/// The value's own type name and every base type's, so a parameter declared at a base is
/// applicable. Interfaces are not walked: `hierarchy` follows `extends` only, and a wrong
/// `true` here would pick an overload the compiler would not.
fn base_type_names(value: &ComPtr<ICorDebugValue>, modules: &Modules) -> Vec<String> {
    let Ok(peeled) = values::peel(value) else { return Vec::new() };
    let Ok(chain) = values::hierarchy(&peeled.ty, modules) else { return Vec::new() };
    chain
        .iter()
        .filter_map(|(t, _, _, _)| types::type_name(t, modules).ok())
        .collect()
}

// =========================================================================================
// Running it
// =========================================================================================

fn run_call(
    chosen: &Candidate,
    receiver: Option<ComPtr<ICorDebugValue>>,
    args: Vec<Arg>,
    lead: &str,
    frame: &FrameInfo,
    modules: &Modules,
) -> Result<Carried> {
    let module = modules
        .get(chosen.module_idx)
        .ok_or_else(|| Error::State("module went away".into()))?;

    let mut memory = DebuggeeMemory::new(modules, Some(&frame.frame));
    let mut values_in: Vec<cil::Value> = Vec::new();
    if !chosen.is_static {
        let Some(receiver) = receiver else {
            return Err(Error::Message(format!(
                "An object reference is required for the non-static field, method, or property '{}'",
                chosen.declaring
            )));
        };
        values_in.push(cil::Value::Obj(memory.intern(&receiver)));
    }
    for (arg, param) in args.into_iter().zip(&chosen.params) {
        values_in.push(to_stack(arg, param, &mut memory, lead)?);
    }

    let method = super::memory::method_id(chosen.module_idx, chosen.token);
    let mut interpreter = cil::Interpreter::new(cil::Budget::default());
    // `invoke` rather than `run`: this must be exactly what a `callvirt` does, or an
    // overridden `ToString` would be answered by the base declaration the binder found and
    // `Object.ToString()` would never reach its intrinsic. `run` skips both.
    let outcome = interpreter.invoke(&mut memory, method, Default::default(), values_in, !chosen.is_static);

    let value = match outcome {
        Ok(Some(value)) => value,
        Ok(None) => return Ok(Carried::Void),
        Err(cil::ExecError::Thrown { type_name, .. }) => {
            let what = type_name.unwrap_or_else(|| "an exception".into());
            return Err(Error::Message(format!("{lead}the call threw {what}")));
        }
        Err(cil::ExecError::Budget(what)) => {
            return Err(Error::Message(format!("{lead}the call ran out of {what}")));
        }
        Err(other) => return Err(Error::Unsupported(format!("{lead}{other}"))),
    };

    // Read back at the type the *signature* declares, not at the stack type: III.1.1
    // widens `bool`, `byte` and `char` all to int32, and only the signature says which.
    let props = module.metadata.method_props(chosen.token)?;
    if types::returns_void(&props.signature) {
        return Ok(Carried::Void);
    }
    let declared = types::method_return_type_name(&module.metadata, &props.signature, &[], &[]);
    Ok(match value {
        cil::Value::Obj(r) => match memory.value_of(r) {
            Some(live) => Carried::Live(live.clone()),
            None => Carried::Computed(CsValue::Null),
        },
        cil::Value::Str(text) => Carried::Computed(CsValue::String(text)),
        other => match cs_type(&declared).and_then(|t| super::intrinsic::as_primitive(t, &other)) {
            Some(cs) => Carried::Computed(cs),
            None => {
                return Err(Error::Unsupported(format!(
                    "{lead}it returns a '{declared}', which is not rendered yet"
                )))
            }
        },
    })
}

/// One argument, converted to the parameter's type and put on the interpreter's stack.
///
/// **The conversion happens here rather than inside the callee**, because C# applies it at
/// the call site: `Calc2(float,float,float)` called with `1` receives a `float`, and
/// pushing an int32 would have the body's `mul` read two different stack types and refuse.
fn to_stack(arg: Arg, param: &str, memory: &mut DebuggeeMemory<'_>, lead: &str) -> Result<cil::Value> {
    match arg.value {
        Carried::Live(value) => {
            // A live value already has the declared type where the conversion is identity;
            // where it is a widening, the CLR's own stack does it (III.1.1) for everything
            // but `int`-to-floating, which `conv.r8` in the callee would have done.
            let stack = memory
                .to_stack(&value)
                .map_err(|e| Error::Unsupported(format!("{lead}{e}")))?;
            Ok(match (cs_type(param), &stack) {
                (Some(CsType::Float | CsType::Double), cil::Value::I32(v)) => cil::Value::F(f64::from(*v)),
                (Some(CsType::Float | CsType::Double), cil::Value::I64(v)) => cil::Value::F(*v as f64),
                _ => stack,
            })
        }
        Carried::Computed(value) => {
            let value = match cs_type(param) {
                Some(target) => primitive::convert(&value, target)
                    .map_err(|e| Error::Message(format!("{lead}{}", e.message())))?,
                None => value,
            };
            cs_value_to_stack(&value).ok_or_else(|| {
                Error::Unsupported(format!(
                    "{lead}a '{}' argument is a struct, and a struct on the interpreter's stack is M3b",
                    value.ty().name()
                ))
            })
        }
        Carried::Void => Err(Error::Message(format!(
            "{lead}an expression that returns no value cannot be an argument"
        ))),
    }
}

/// A C# value as the CLR's evaluation stack holds it (III.1.1.1).
fn cs_value_to_stack(value: &CsValue) -> Option<cil::Value> {
    Some(match value {
        CsValue::Bool(b) => cil::Value::I32(i32::from(*b)),
        CsValue::Char(c) => cil::Value::I32(i32::from(*c)),
        CsValue::SByte(v) => cil::Value::I32(i32::from(*v)),
        CsValue::Byte(v) => cil::Value::I32(i32::from(*v)),
        CsValue::Short(v) => cil::Value::I32(i32::from(*v)),
        CsValue::UShort(v) => cil::Value::I32(i32::from(*v)),
        CsValue::Int(v) => cil::Value::I32(*v),
        CsValue::UInt(v) => cil::Value::I32(*v as i32),
        CsValue::Long(v) => cil::Value::I64(*v),
        CsValue::ULong(v) => cil::Value::I64(*v as i64),
        CsValue::Float(v) => cil::Value::F(f64::from(*v)),
        CsValue::Double(v) => cil::Value::F(*v),
        CsValue::String(s) => cil::Value::Str(s.clone()),
        CsValue::Null => cil::Value::Obj(cil::Ref::NULL),
        // A `decimal` is a 16-byte struct with no stack type of its own. §8 question 1's
        // copy is what carries one, and it arrives with `Value::Struct`.
        CsValue::Decimal(_) => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use csharp_expr::parse;

    fn shape(text: &str) -> Option<(String, usize)> {
        let parsed = parse(text);
        let chain = chain_of(parsed.expr.as_ref()?)?;
        let root = match &chain.root {
            Root::Name(n) => format!("name {n}"),
            Root::Literal(_) => "literal".to_string(),
            Root::BareCall { name, .. } => format!("bare call {name}"),
        };
        Some((root, chain.links.len()))
    }

    #[test]
    fn a_chain_without_a_call_is_not_this_walks_business() {
        // Phase 1 owns these, and taking them here would turn a live value into a
        // synthetic and lose its expansion.
        assert_eq!(shape("a"), None);
        assert_eq!(shape("a.b.c"), None);
        assert_eq!(shape("a[0].b"), None);
    }

    #[test]
    fn the_root_is_whatever_the_call_hangs_off() {
        assert_eq!(shape("Calc1()"), Some(("bare call Calc1".into(), 0)));
        assert_eq!(shape("a.Calc1()"), Some(("name a".into(), 1)));
        assert_eq!(shape("this.ToString()"), Some(("name this".into(), 1)));
        assert_eq!(shape("7.ToString()"), Some(("literal".into(), 1)));
        assert_eq!(shape("\"s\".ToString()"), Some(("literal".into(), 1)));
        assert_eq!(shape("a.b.Calc2().c"), Some(("name a".into(), 3)));
    }

    /// A named argument binds by name and a `ref` argument writes back. Reading either
    /// positionally would answer confidently, so the shape is declined instead.
    #[test]
    fn a_named_or_modified_argument_is_declined_rather_than_read_positionally() {
        assert_eq!(shape("f(x: 1)"), None);
        assert_eq!(shape("f(ref x)"), None);
    }

    #[test]
    fn a_constant_expression_is_recognised_through_parentheses_and_operators() {
        let c = |t: &str| is_constant(parse(t).expr.as_ref().unwrap());
        assert!(c("1"));
        assert!(c("(1 + 2)"));
        assert!(c("-1"));
        assert!(!c("i"));
        assert!(!c("i + 1"));
    }
}
