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
//! **M3b is everything generic, and the binder works in two vocabularies to get there.**
//! Overload resolution works in *names* — a parameter declared `T` on
//! `TestGeneric<int, string>` is the string `int`, which is the one vocabulary an
//! argument's described type and `CsType::name` share — while the interpreter needs live
//! `ICorDebugType`s, which `eval::instantiate` builds from the same three sources §8
//! question 2 names: the receiver's own type, the arguments the user wrote, and inference.
//! Inference is deliberately the narrow kind: a method type parameter that *is* a
//! parameter's whole type is bound to the argument's type, and anything else refuses by
//! name rather than guessing, because a body run under the wrong instantiation reads the
//! wrong field offsets and answers confidently.
//!
//! **An extension method is a scan, not a lookup**, and it happens only after the receiver's
//! own hierarchy has nothing: a static method of some other class entirely, marked
//! `[Extension]`, whose first parameter takes the receiver. C#'s own CS1061 has a clause
//! for exactly this case and the refusal keeps it.
//!
//! **A refusal and a throw are still different answers** (§8 question 4), and a null
//! receiver is a throw. Phase 1's response shape has nowhere to put one, so today it comes
//! back as a failure with the exception's own sentence; the vsdbg-shaped response is its
//! own item and re-opens the entries that record the difference.

use std::cmp::Ordering;

use csharp_expr::ast::{Expr, ExprKind, InterpolationPart, Literal, TypeRef};
use csharp_expr::span::Span;
use icordebug::*;

use super::primitive::{CsType, CsValue};
use super::{fold, instantiate, memory::DebuggeeMemory, primitive, TypePrefix};
use crate::frames::{self, FrameInfo};
use crate::module::Modules;
use crate::types;
use crate::values;
use crate::values::{Resolved, UninitialisedStatic};
use crate::{Error, Result};

const MD_STATIC: u32 = 0x0010;

/// What a lambda is refused as, everywhere it turns up somewhere only a value belongs.
/// A lambda has no value of its own in C# either -- it has a *conversion* to a delegate
/// type and nothing else -- so this is the language's own answer rather than a limit of
/// ours, and `evaluate("x => x")` is supposed to fail.
pub(super) const LAMBDA_IS_NOT_A_VALUE: &str =
    "a lambda has no value of its own; it can only be passed to something that takes a delegate";

// =========================================================================================
// The shape: a chain that contains a call, or a generic name
// =========================================================================================

/// One link of a chain, after the root.
#[derive(Debug, Clone)]
enum Link {
    /// `.b`, `?.b`, or a generic type segment `.Nested<char, bool>` on the way to a
    /// static member.
    Member { name: String, type_args: Vec<TypeRef>, null_conditional: bool },
    /// `a[0]`, `dict["c"]`, `grid[i, j]`: the arguments as written, because an indexer
    /// binds them the way a call binds its own (M4). Phase 1 keeps its integer-literal
    /// form; this one has to carry the expressions.
    /// `?[` is the null-conditional form (C# §12.8.13).
    Index { args: Vec<Expr>, span: Span, null_conditional: bool },
    Call { name: String, type_args: Vec<TypeRef>, args: Vec<Expr>, null_conditional: bool, span: Span },
}

/// What the chain hangs off.
#[derive(Debug, Clone)]
enum Root {
    /// `a`, `this`, `int` — resolved exactly as the Phase 1 walk resolves them — or a
    /// generic type name, `TestGeneric<int, string>`, which nothing but a type can be.
    Name { name: String, type_args: Vec<TypeRef> },
    /// `string.IsNullOrEmpty(s)`, `object.ReferenceEquals(a, b)`: a predefined type keyword,
    /// which names exactly one framework type and can be nothing else -- not a local, not a
    /// member of `this`, not a type the program declares.
    Keyword(String),
    /// `7.ToString()`, `"string".ToString()`: a literal receiver, which the corpus asks for
    /// in four spellings and which folds in our own process.
    Literal(Literal),
    /// `Calc1()`, `stGetInt(111)`, `test2<int>(10)`: the call *is* the root, so the method
    /// is looked up in the frame's own class rather than on a receiver.
    BareCall { name: String, type_args: Vec<TypeRef>, args: Vec<Expr>, span: Span },
    /// `(a?.b).c`: a parenthesised null-conditional chain with more after it. The
    /// parentheses end what `?.` short-circuits (C# §12.8.8), so the inner chain is
    /// evaluated on its own -- null when it short-circuits -- and the rest applies to that.
    Group(Box<Expr>),
    /// `new int[] { 1, 2 }`, `new[] { a, b }`, `new int[3]`: an array the evaluation builds in
    /// its own heap, consumed by what follows (`.Length`, `[i]`, a call), and refused as an
    /// answer, as every object the interpretation built is (2026-10-24).
    NewArray(Box<Expr>),
    /// `(a, 2)`, `(x: a, y: 2)`: a tuple literal, a `ValueTuple` copy the evaluation holds
    /// (2026-10-24).
    Tuple(Box<Expr>),
    /// A shape C# rejects at parse time that this parser reads another way, refused with the
    /// compiler's sentence: `new int[3][2]` is a jagged array's rank specifier to C# (CS0178),
    /// not an index into `new int[3]`.
    Refused(String),
    /// `(object)5`, `(IEnumerable)numbers`, `((string)o).Length`: a cast to a type that is not
    /// a C# primitive -- or to `string` with something after it -- which the fold does not
    /// take (C# §12.9.7, 2026-10-25). Its target is the static type the rest of the chain is
    /// bound on.
    Cast { ty: TypeRef, operand: Box<Expr>, span: Span },
    /// `(someInt + 1).HasValue`, `((int?)5).Value`, `((long)x).ToString()`: an operator or a
    /// cast to a C# primitive or its `T?`, in parentheses, with something after it
    /// (2026-10-31). The fold computes it -- under the lambda scope, so `(m + 1).HasValue` in
    /// a body sees `m` -- and the rest of the chain is walked from what it answered: a `T?`
    /// as the `Nullable<T>` copy it is (its members are `Nullable<T>`'s), anything else as the
    /// computed value.
    Folded(Box<Expr>),
}

/// Whether the expression is one the fold computes and a chain can continue from
/// ([`Root::Folded`]): an operator, a conditional, a `??`, or a cast to a C# primitive other
/// than `string` or to a primitive's `T?`.
fn folded_receiver(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Unary { .. } | ExprKind::Binary { .. } | ExprKind::Conditional { .. } | ExprKind::Coalesce { .. } => true,
        ExprKind::Cast { ty, .. } => {
            fold::nullable_primitive_type(ty).is_some() || fold::primitive_type(ty).is_some_and(|t| t != CsType::String)
        }
        _ => false,
    }
}

struct Chain {
    root: Root,
    links: Vec<Link>,
}

/// Read the expression as a chain containing at least one call or one generic name, or
/// hand back.
///
/// This runs *after* the Phase 1 chain walk has refused, never before it, for the same
/// reason M1b's fold does: a chain with no call in it must keep coming back as a live
/// value that expands. A generic *name* is taken here too because Phase 1 refuses one on
/// its shape, and `TestGeneric<int, string>.static_i1` is a static read that only needs
/// the type built.
fn chain_of(expr: &Expr) -> Option<Chain> {
    let mut links = Vec::new();
    let root = walk(expr, &mut links)?;
    links.reverse();
    let has_call = matches!(root, Root::BareCall { .. })
        || links.iter().any(|l| matches!(l, Link::Call { .. }));
    let has_type_args = matches!(&root, Root::Name { type_args, .. } if !type_args.is_empty())
        || links.iter().any(|l| matches!(l, Link::Member { type_args, .. } if !type_args.is_empty()));
    // An index whose arguments are not all integer literals is a shape Phase 1 cannot
    // walk at all -- `dict["c"]`, `a[i1 + i4]` -- so it comes here. An index that *is* all
    // literals stays with Phase 1, which hands a non-array receiver back to the indexer
    // below rather than round-tripping every `a[0]` in the corpus through the binder.
    let has_index_expr = links
        .iter()
        .any(|l| matches!(l, Link::Index { args, .. } if !args.iter().all(is_index_literal)));
    // `string.Empty`, `int.MaxValue`: Phase 1 refuses a keyword root on its shape, because
    // it names a framework type and that walk only looks in the frame's own module.
    let keyword_root = matches!(root, Root::Keyword(_));
    // `a?.b`, `a?[0]`: Phase 1 refuses either on its shape (2026-10-24).
    let new_array = matches!(root, Root::NewArray(_) | Root::Refused(_) | Root::Tuple(_) | Root::Cast { .. } | Root::Folded(_));
    let null_conditional = matches!(root, Root::Group(_))
        || links.iter().any(|l| match l {
            Link::Member { null_conditional, .. } | Link::Index { null_conditional, .. } | Link::Call { null_conditional, .. } => *null_conditional,
        });
    // `"abc".Length`, `'c'.MaxValue`: a member of a literal, which Phase 1 refuses on its shape
    // (it walks names) while the binder reads it off the computed value (2026-11-02; the
    // compiler sweep's `strings` set, where `("ab" + vi).Length` answered and `"abc".Length`
    // did not).
    let literal_root = matches!(root, Root::Literal(_)) && !links.is_empty();
    (has_call || has_type_args || has_index_expr || keyword_root || null_conditional || new_array || literal_root).then_some(Chain { root, links })
}

/// Whether a chain's own spine -- its members, indexes and calls, not their arguments --
/// has a `?.` or a `?[` in it.
fn conditional_spine(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Member { receiver, null_conditional, .. } | ExprKind::Index { receiver, null_conditional, .. } => {
            *null_conditional || conditional_spine(receiver)
        }
        ExprKind::Invoke { callee, .. } => conditional_spine(callee),
        _ => false,
    }
}

/// Whether the index is the integer literal Phase 1's own walk accepts.
fn is_index_literal(arg: &Expr) -> bool {
    matches!(&arg.kind, ExprKind::Literal(Literal::Int { value, .. }) if u32::try_from(*value).is_ok())
}

fn walk(expr: &Expr, links: &mut Vec<Link>) -> Option<Root> {
    match &expr.kind {
        ExprKind::Ident { name, type_args } => Some(Root::Name { name: name.clone(), type_args: type_args.clone() }),
        ExprKind::This => Some(Root::Name { name: "this".to_string(), type_args: Vec::new() }),
        // The debugger's own variables are locals by name (`FrameInfo::pseudo`), so a call
        // on one -- `$exception.GetType()`, `$returnValue.ToString()` -- binds as on a local.
        ExprKind::PseudoVar(name) => Some(Root::Name { name: name.clone(), type_args: Vec::new() }),
        ExprKind::PredefinedType(k) => Some(Root::Keyword(k.text().to_string())),
        ExprKind::Literal(lit) => Some(Root::Literal(lit.clone())),
        // A null-conditional chain in parentheses with something after them is its own
        // chain: what `?.` skips stops at the parenthesis.
        ExprKind::Paren(inner) if !links.is_empty() && conditional_spine(inner) => Some(Root::Group(inner.clone())),
        // `(someInt + 1).HasValue`, `((int?)5).Value` (2026-10-31): the fold's value, then
        // the chain.
        ExprKind::Paren(inner) if !links.is_empty() && folded_receiver(inner) => Some(Root::Folded(inner.clone())),
        ExprKind::Paren(inner) => walk(inner, links),
        ExprKind::New { ty, args, array_sizes, .. }
            if args.is_empty() && (ty.is_none() || !array_sizes.is_empty() || ty.as_ref().is_some_and(|t| !t.array_ranks.is_empty())) =>
        {
            Some(Root::NewArray(Box::new(expr.clone())))
        }
        ExprKind::Tuple(_) => Some(Root::Tuple(Box::new(expr.clone()))),
        // A cast the fold does not take: to a type that is not a C# primitive, or to `string`
        // with a member, an index or a call after it. A primitive target with nothing after
        // it stays the fold's, which converts numbers (2026-10-25). So does a cast to a C#
        // primitive's `T?` with nothing after it -- `(long?)someInt`, `(int?)null`, the
        // nullable conversions of §10.6 (2026-10-26); with a member after it, it is this
        // walk's, which refuses a cast to a value type by name.
        ExprKind::Cast { ty, .. } if links.is_empty() && fold::nullable_primitive_type(ty).is_some() => None,
        ExprKind::Cast { ty, operand }
            if fold::primitive_type(ty).is_none() || (!links.is_empty() && fold::primitive_type(ty) == Some(CsType::String)) =>
        {
            Some(Root::Cast { ty: ty.clone(), operand: operand.clone(), span: expr.span })
        }
        ExprKind::Member { receiver, name, type_args, null_conditional } => {
            links.push(Link::Member { name: name.clone(), type_args: type_args.clone(), null_conditional: *null_conditional });
            walk(receiver, links)
        }
        ExprKind::Index { receiver, .. }
            if matches!(&receiver.kind, ExprKind::New { ty: Some(_), array_sizes, initializer, .. } if !array_sizes.is_empty() && initializer.is_empty()) =>
        {
            Some(Root::Refused("Invalid rank specifier: expected ',' or ']'".to_string()))
        }
        ExprKind::Index { receiver, args, null_conditional } if !args.is_empty() => {
            links.push(Link::Index { args: args.clone(), span: expr.span, null_conditional: *null_conditional });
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
                ExprKind::Member { receiver, name, type_args, null_conditional } => {
                    links.push(Link::Call {
                        name: name.clone(),
                        type_args: type_args.clone(),
                        args: values,
                        null_conditional: *null_conditional,
                        span: expr.span,
                    });
                    walk(receiver, links)
                }
                ExprKind::Ident { name, type_args } => {
                    Some(Root::BareCall { name: name.clone(), type_args: type_args.clone(), args: values, span: expr.span })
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
    /// A struct copy the interpretation computed (`values::StructCopy`): shown with its
    /// fields, and a member of it is read from the copy; nothing else is done with one.
    Copy(values::StructCopy),
    /// M5: a lambda the user wrote, on its way to a parameter that takes a delegate. It is
    /// never a *result* -- `evaluate("x => x")` has nothing to show and says so -- only ever
    /// an argument, which is why it carries no type and takes no part in conversions beyond
    /// being applicable.
    Lambda(LambdaArg),
    /// The answer of a null-conditional chain (C# §12.8.8, §12.8.13), whose C# type is not
    /// its value's own: `null` of the type the rest of the chain would have had when it
    /// short-circuits (`conditional_access_null?.member` is a null `conditional_access1`),
    /// and a value-type answer lifted to `T?` when it does not (`child?.i_child` is the
    /// `int?` 402). Always the end of a chain.
    Typed { value: Option<CsValue>, type_name: String },
    /// An object or an array **the interpretation built**, on
    /// its way to the next link of the chain (`EVALUATOR.md` section 8 question 8, stage 1:
    /// "the iterator `Where` returns to `Count`"). It means something only in the
    /// interpretation that built it, which the chain walk keeps alive for the rest of the
    /// chain ([`Kept`]); it is never an answer, an argument or an operand, and a chain that
    /// ends at one is refused by the type it built, with the sentence it always had.
    Built {
        value: cil::Value,
        ty: ComPtr<ICorDebugType>,
        type_name: String,
        /// The refusal's lead for the link that built it: `'nums.Where(n => n > 3)' is not
        /// evaluated: `, so a chain ending at it names what it ended at.
        lead: String,
    },
}

/// The interpretation a chain keeps alive across its links while what it carries is an
/// object that interpretation built ([`Carried::Built`]). One per chain walk, taken by the
/// next call and given back only when that call builds again, so it lives exactly as long as
/// an object of its own is in hand.
struct Kept<'a> {
    memory: DebuggeeMemory<'a>,
    interpreter: cil::Interpreter,
}

/// A chain that ended at an object its interpretation built: refused by the type, as an
/// intermediate's result always was (stage 2 of section 8 question 8 is not decided).
fn built_refusal(lead: &str, type_name: &str) -> Error {
    Error::Unsupported(format!("{lead}{}", super::built_sentence(type_name)))
}

/// A lambda argument, owned: the AST outlives the argument list it was parsed from, and
/// borrowing it here would put a lifetime on `Arg` and on every overload-resolution type
/// that holds one, for this one case.
#[derive(Clone)]
struct LambdaArg {
    parameters: Vec<String>,
    body: Expr,
}

// =========================================================================================
// The entry point
// =========================================================================================

/// Evaluate an expression that contains a call or a generic name, or hand back `None` so
/// the caller can go on to the fold.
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
) -> Option<Result<Leaf>> {
    let chain = chain_of(tree)?;
    Some(match walk_chain(chain, source, frame, modules) {
        // A call that returns `T?` hands back a copy of the `Nullable<T>`, which the fold
        // takes as the lifted operand it is (`ledger.Peek(2) ?? 5`, `ledger.Peek(2) + 1`;
        // 2026-11-02 -- refused until then, as every copy is below).
        Ok(Carried::Copy(copy)) if copy.nullable => Ok(Leaf::Nullable(copy)),
        walked => as_value(walked, frame, modules).map(Leaf::Value),
    })
}

/// What [`evaluate_as_value`] hands the fold: a C# primitive, or a `Nullable<T>` a call
/// returned, as a copy, for the fold to read as a lifted operand.
pub enum Leaf {
    Value(CsValue),
    Nullable(values::StructCopy),
}

/// A walked chain as a C# value, for a fold that wants an operand. A live value that is
/// not a primitive comes back as an *empty* `Unsupported`, which the fold reads as "not
/// primitive" and refuses whole rather than with a sentence about this operand.
fn as_value(walked: Result<Carried>, frame: &FrameInfo, modules: &Modules) -> Result<CsValue> {
    match walked {
        Ok(Carried::Computed(v)) => Ok(v),
        Ok(Carried::Live(v)) => match super::primitive_of(&v, modules, frame) {
            Some(cs) => Ok(cs),
            None => Err(Error::Unsupported(String::new())),
        },
        Ok(Carried::Void) => Err(Error::Message(
            "an expression that returns no value cannot be an operand".to_string(),
        )),
        Ok(Carried::Lambda(_)) => Err(Error::Message(LAMBDA_IS_NOT_A_VALUE.to_string())),
        Ok(Carried::Copy(_)) => Err(Error::Unsupported(String::new())),
        // A null `string` is a null-conditional answer the fold can use as it is (`test_null?.A
        // ?? "none"`), and since 2026-10-31 so is a null of a class -- a call's typed null
        // (`people.Find(..) == null`), a null-conditional's -- as the null it is to `==`, as a
        // call's null was before it carried its type. A lifted `int?` it cannot.
        Ok(Carried::Typed { value: None, type_name }) if !type_name.ends_with('?') => Ok(CsValue::Null),
        Ok(Carried::Typed { .. }) => Err(Error::Unsupported(String::new())),
        Ok(Carried::Built { lead, type_name, .. }) => Err(built_refusal(&lead, &type_name)),
        Err(e) => Err(e),
    }
}

/// The same walk for a chain rooted at a **lambda parameter**: `p.Name.StartsWith('B')`,
/// `p.IsOlderThan(30)`, `p.Age.ToString()` inside the body of a lambda the debuggee's own
/// code is calling back (2026-09-25, the increment after `evaluate_chain_from`).
///
/// [`walk_chain`] resolves a root name against the frame, which has never heard of `p`.
/// Here the root is `root`, the live value the program passed the predicate, and the rest
/// is [`continue_chain`] exactly as for a local: the members walk, the call binds its
/// overload against the receiver's type and its arguments, and the interpreter runs the
/// body. Nothing about the *call* is different, which is the point -- a method that
/// answers on a local answers here, and one that stops at a placeholder stops at the same
/// placeholder.
///
/// The root is the parameter's live value where it has one, else the primitive the
/// interpreter holds it as (an element of a `List<int>` is an int32 on its stack and nothing
/// in the debuggee), on which the walk answers what it answers on any computed receiver:
/// `n.ToString()` through the intrinsic, and a refusal naming the method for the rest.
///
/// `None` where the expression is not this walk's shape, or is not rooted at `root_name`
/// at all; the caller says what it was instead. A result that is a live object rather than
/// a primitive is refused here with the sentence the member walk uses for the same thing,
/// because the fold cannot hold an object.
pub(super) fn evaluate_as_value_from(
    live: Option<&ComPtr<ICorDebugValue>>,
    computed: Option<&CsValue>,
    root_name: &str,
    tree: &Expr,
    source: &str,
    frame: &FrameInfo,
    modules: &Modules,
) -> Option<Result<CsValue>> {
    let chain = chain_of(tree)?;
    if !rooted_at(&chain, root_name) {
        return None;
    }
    let root = match (live, computed) {
        (Some(v), _) => Carried::Live(v.clone()),
        (None, Some(v)) => Carried::Computed(v.clone()),
        (None, None) => return None,
    };
    let walked = continue_chain(root, chain.links, None, source, frame, modules);
    Some(match walked {
        Ok(Carried::Live(v)) if super::primitive_of(&v, modules, frame).is_none() => {
            let text = tree.span.slice(source).unwrap_or_default();
            Err(Error::Message(super::not_a_primitive(text, &v, frame, modules)))
        }
        other => as_value(other, frame, modules),
    })
}

/// [`evaluate_as_value_from`] for a lambda parameter held as a **struct copy** (2026-10-26):
/// `d.Year` on a `DateTime`, `s.X` and `s.Total` on a user's struct, `s.Dot(s)`. Every chain
/// shape is taken here, plain members included, because a copy has no live value for the
/// member walk to start from: the copy's own walk reads a field from the copy and a property
/// through its getter interpreted against it ([`super::getter::copy_member`]), and a call binds
/// on the copy's type with the copy as its receiver, as for a struct a call computed. A chain
/// that ends at a struct (a copy, or one the program holds) is refused with the member walk's
/// sentence, because the fold cannot hold one.
pub(super) fn evaluate_as_value_from_copy(
    copy: &values::StructCopy,
    root_name: &str,
    tree: &Expr,
    source: &str,
    frame: &FrameInfo,
    modules: &Modules,
) -> Option<Result<CsValue>> {
    let mut links = Vec::new();
    let root = walk(tree, &mut links)?;
    links.reverse();
    if links.is_empty() || !matches!(&root, Root::Name { name, type_args } if name == root_name && type_args.is_empty()) {
        return None;
    }
    let text = tree.span.slice(source).unwrap_or_default();
    Some(match continue_chain(Carried::Copy(copy.clone()), links, None, source, frame, modules) {
        Ok(Carried::Live(v)) if super::primitive_of(&v, modules, frame).is_none() => Err(Error::Message(super::not_a_primitive(text, &v, frame, modules))),
        Ok(Carried::Copy(inner)) => Err(Error::Message(format!(
            "'{text}' is a '{}', and a lambda's body is evaluated only when it comes to a C# primitive",
            inner.type_name
        ))),
        other => as_value(other, frame, modules),
    })
}

/// The struct a chain from a lambda parameter held as a **struct copy** comes to, where it
/// comes to one -- `d => d.Date` on a `DateTime` (2026-10-26): the copy the walk carries at
/// its end, for the delegate to hand back. `None` where the expression is not a chain rooted
/// at `root_name`, or ends at anything but a copy; the fold then says what it is, as before.
pub(super) fn struct_from_copy(
    copy: &values::StructCopy,
    root_name: &str,
    tree: &Expr,
    source: &str,
    frame: &FrameInfo,
    modules: &Modules,
) -> Option<values::StructCopy> {
    let mut links = Vec::new();
    let root = walk(tree, &mut links)?;
    links.reverse();
    if links.is_empty() || !matches!(&root, Root::Name { name, type_args } if name == root_name && type_args.is_empty()) {
        return None;
    }
    match continue_chain(Carried::Copy(copy.clone()), links, None, source, frame, modules) {
        Ok(Carried::Copy(inner)) if !inner.nullable => Some(inner),
        _ => None,
    }
}

/// [`struct_from_copy`] for a lambda parameter the program holds **live** (2026-10-26): a chain
/// with a call in it that comes to a struct copy -- `t => t.Start.AddDays(1)` on a class
/// element's `DateTime` field -- answers that copy, for the delegate to hand back; a throw on
/// the way (a call through a null) is the throw. `None` for any other chain or end, which the
/// fold then says what it is, as before.
pub(super) fn struct_from_live(
    live: &ComPtr<ICorDebugValue>,
    root_name: &str,
    tree: &Expr,
    source: &str,
    frame: &FrameInfo,
    modules: &Modules,
) -> Option<Result<values::StructCopy>> {
    let chain = chain_of(tree)?;
    if !rooted_at(&chain, root_name) {
        return None;
    }
    // Typed first by the declarations it binds to, never by running it, so a body that
    // comes to anything but a struct (`p.IsOlderThan(30)`) is walked once, by the fold.
    let root_type = values::peel(live).ok()?.ty;
    let declared = declared_chain_type(tree, &[(root_name.to_string(), LambdaParamType::Declared(root_type))], modules)?;
    let mut et = 0u32;
    com_call!(declared, GetType, &mut et).ok()?;
    let name = types::type_name(&declared, modules).ok()?;
    if et != ELEMENT_TYPE_VALUETYPE || cs_type(&name).is_some() || name.ends_with('?') {
        return None;
    }
    match continue_chain(Carried::Live(live.clone()), chain.links, None, source, frame, modules) {
        Ok(Carried::Copy(inner)) if !inner.nullable => Some(Ok(inner)),
        Err(e @ Error::Thrown(_)) => Some(Err(e)),
        _ => None,
    }
}

/// An operator in a lambda's body over a parameter held as a struct copy -- `d > dates[0]`
/// on a `DateTime` -- as the C# value it answers: the operator the operand types declare
/// (C# §12.4.4), bound and interpreted by [`user_operator`] exactly as for two locals, the
/// copy passed as the argument it is (2026-10-26). `None` where the expression is not an
/// operator over a program type.
pub(super) fn operator_as_value(tree: &Expr, source: &str, frame: &FrameInfo, modules: &Modules) -> Option<Result<CsValue>> {
    Some(as_value(user_operator(tree, source, frame, modules)?, frame, modules))
}

/// Whether the chain hangs off the plain name `name`: `p.Name.StartsWith('B')` is rooted at
/// `p`; `Calc()`, `7.ToString()` and `p<int>.M()` are rooted at nothing a lambda parameter
/// could be.
fn rooted_at(chain: &Chain, name: &str) -> bool {
    matches!(&chain.root, Root::Name { name: n, type_args } if n == name && type_args.is_empty())
}

fn run_chain(chain: Chain, source: &str, frame: &FrameInfo, modules: &Modules) -> Result<ComPtr<ICorDebugValue>> {
    carried_result(walk_chain(chain, source, frame, modules)?)
}

/// What the walk carries at its end, as an evaluation's answer: a live value, or one of the
/// marker errors the session renders a computed answer from.
fn carried_result(carried: Carried) -> Result<ComPtr<ICorDebugValue>> {
    match carried {
        Carried::Live(v) => Ok(v),
        Carried::Computed(v) => Err(super::synthetic(&v)),
        // The wording is Visual Studio's and both oracles', which matters here for the
        // reason it always does: a client shows this string to a person.
        Carried::Void => Err(Error::Synthetic {
            value: "Expression has been evaluated and has no value".to_string(),
            type_name: "void".to_string(),
        }),
        Carried::Lambda(_) => Err(Error::Message(LAMBDA_IS_NOT_A_VALUE.to_string())),
        Carried::Copy(copy) => Err(Error::Copy(copy)),
        Carried::Typed { value: None, type_name } => Err(Error::Synthetic { value: "null".to_string(), type_name }),
        // A value a cast boxed (`(object)5`) renders as the value, at its own type, as a box
        // a call returns does (2026-10-25).
        Carried::Typed { value: Some(v), type_name } if !type_name.ends_with('?') => Err(super::synthetic(&v)),
        // The value as it renders on its own, under the lifted type: `402`, `int?` -- what
        // a `Nullable<int>` the program holds renders as.
        Carried::Typed { value: Some(v), type_name } => match super::synthetic(&v) {
            Error::Synthetic { value, .. } => Err(Error::Synthetic { value, type_name }),
            other => Err(other),
        },
        Carried::Built { lead, type_name, .. } => Err(built_refusal(&lead, &type_name)),
    }
}

// =========================================================================================
// Walking the chain
// =========================================================================================

fn walk_chain(chain: Chain, source: &str, frame: &FrameInfo, modules: &Modules) -> Result<Carried> {
    let locals = frames::locals(frame, modules)?;
    // What the root turned out to be, where that changes what a refusal on it can say.
    // The chain walk in `mod.rs` keeps the same note for the same reason: `str[2 + 2]` is
    // this path rather than that one only because `2 + 2` is an operator.
    let mut origin: Option<UninitialisedStatic> = None;
    let current = match &chain.root {
        Root::Literal(lit) => Carried::Computed(
            primitive::literal(lit).map_err(|e| Error::Message(e.message()))?,
        ),
        Root::Refused(sentence) => return Err(Error::Message(sentence.clone())),
        Root::Tuple(tuple) => {
            let (copy, names) = tuple_literal(tuple, source, frame, modules)?;
            // An element's name is the compiler's alias for its `ItemN` field.
            let mut links = chain.links;
            if let Some(Link::Member { name, type_args, .. }) = links.first_mut() {
                if type_args.is_empty() {
                    if let Some(i) = names.iter().position(|n| n.as_deref() == Some(name.as_str())) {
                        *name = format!("Item{}", i + 1);
                    }
                }
            }
            return continue_chain(Carried::Copy(copy), links, None, source, frame, modules);
        }
        Root::NewArray(new) => {
            let (built, kept) = new_array(new, source, frame, modules)?;
            return continue_chain_kept(built, chain.links, None, source, frame, modules, Some(kept));
        }
        // `(T)x`: the operand converted to `T`, and the rest of the chain bound on `T`.
        Root::Cast { ty, operand, span } => {
            let quoted = span.slice(source).unwrap_or_default();
            let target = instantiate::type_from_ast(ty, frame, modules)?;
            let cast = cast_to(&target, operand, quoted, source, frame, modules)?;
            return continue_chain_typed(cast, Some(target), chain.links, None, source, frame, modules, None);
        }
        // `(someInt + 1).HasValue`: the fold's answer, under the lambda scope (2026-10-31).
        Root::Folded(inner) => {
            let visible = super::LambdaScope::visible(source);
            let quoted = inner.span.slice(source).unwrap_or_default();
            match super::fold_under_scope(inner, source, &visible, frame, modules) {
                Ok(operand) => folded_carried(&operand, frame, modules)?,
                Err(Error::Unsupported(m)) if m.is_empty() => {
                    return Err(Error::Unsupported(format!("'{quoted}' is not evaluated: it is not an expression this evaluator folds")))
                }
                Err(e) => return Err(e),
            }
        }
        // `(a?.b).c`: the parenthesised chain on its own, short-circuit and all.
        Root::Group(inner) => match chain_of(inner) {
            Some(inner) => walk_chain(inner, source, frame, modules)?,
            None => return Err(Error::State("a parenthesised null-conditional chain stopped being one".into())),
        },
        // `Calc1()`, `stGetInt(111)`: looked up in the frame's own class, instance methods
        // through `this` and static ones without.
        Root::BareCall { name, type_args, args, span } => {
            let receiver = locals.iter().find(|(n, _)| n == "this").map(|(_, v)| v.clone());
            let quoted = span.slice(source).unwrap_or(name);
            // **The frame's own class, then each type enclosing it.** C# resolves a bare
            // name in the lexically enclosing scopes, and in a debugger that is not a
            // refinement: an async method's frame belongs to `Program.<FuncAsync>d__6` and
            // a lambda's to `Program.<>c__DisplayClass7_0`, compiler-generated types
            // nested in the class the user actually wrote. Looking only at the frame's own
            // class reports that `test_funct1()` does not exist, naming a type the user
            // has never seen. `type_static` has walked these scopes for static *fields*
            // since Phase 1; this is the same walk for methods -- over *types* now, so a
            // generic frame's class carries the arguments it is running under.
            let mut last = None;
            // **What follows the call is walked from its result.** Until 2026-10-24 this
            // returned the call's result as the whole chain's, so `Calc1().ToString()`
            // answered `Calc1()`'s value; no scenario asks a bare call with links.
            let mut kept = None;
            for ty in enclosing_types(frame, modules) {
                match call_on_type(
                    &ty,
                    Receiver::Implicit(receiver.clone()),
                    name,
                    type_args,
                    args,
                    quoted,
                    source,
                    frame,
                    modules,
                    Some(&mut kept),
                ) {
                    // "No such method" is the only failure worth trying an outer scope
                    // for. Anything else -- a bad argument, an overload we cannot bind --
                    // is about the method we *found*, and re-reporting it from an outer
                    // class would name the wrong type.
                    Err(Error::Message(m)) if m.contains("does not contain a definition") => {
                        last.get_or_insert(Error::Message(m));
                    }
                    other => return continue_chain_kept(other?, chain.links, None, source, frame, modules, kept),
                }
            }
            // `using static System.Math;` then `Max(3, 7)`: the imported types, after every
            // scope the frame itself is in, under the same "no such method" rule.
            for (_, _, class) in super::static_imports(frame, modules) {
                let Ok(ty) = instantiate::instantiate(&class, &[], modules) else { continue };
                match call_on_type(&ty, Receiver::None, name, type_args, args, quoted, source, frame, modules, Some(&mut kept)) {
                    Err(Error::Message(m)) if m.contains("does not contain a definition") => {}
                    other => return continue_chain_kept(other?, chain.links, None, source, frame, modules, kept),
                }
            }
            return Err(last.unwrap_or_else(|| {
                Error::Message(format!("The name '{name}' does not exist in the current context"))
            }));
        }
        Root::Name { name, type_args } => {
            // `Items.Count`, `Count.ToString()` are `this.Items...` where no local is named so:
            // in a display's scope, and in any frame with a `this` (2026-11-01).
            if let Some(this) = super::implicit_this(name, Some(&locals), frame, modules).filter(|_| type_args.is_empty()) {
                let mut links = chain.links;
                links.insert(0, Link::Member { name: name.clone(), type_args: Vec::new(), null_conditional: false });
                return continue_chain(Carried::Live(this), links, None, source, frame, modules);
            }
            let as_local = if type_args.is_empty() {
                match locals.iter().find(|(n, _)| *n == *name) {
                    Some((_, v)) => Ok(Resolved { value: v.clone(), may_be_uninitialised: None }),
                    None => super::resolve_bare_identifier(name, &locals, frame, modules),
                }
            } else {
                // A name with type arguments is a type or nothing.
                Err(Error::Message(format!("The name '{name}' does not exist in the current context")))
            };
            match as_local {
                Ok(read) => {
                    origin = read.may_be_uninitialised;
                    // The static type the first link is bound on, where it is an interface
                    // (C# §12.8.7: member lookup is on the static type; 2026-10-25).
                    let declared = if type_args.is_empty() { name_declared_type(name, source, frame, modules) } else { None };
                    return continue_chain_typed(Carried::Live(read.value), declared, chain.links, origin, source, frame, modules, None);
                }
                // A computed value the name read -- a static property of the frame's class
                // whose getter computes (`Seven`), a `using static` constant -- with links after
                // it: carried on through them, as the member walk carries one, never taken for
                // the whole answer. Until 2026-11-01 it went down the not-found path carrying
                // the value and came back as the answer: `Seven.ToString()` answered 7 (int).
                Err(Error::Synthetic { value, type_name }) if !chain.links.is_empty() => {
                    let parsed = if type_name == "string" { super::string_literal(&value).map(CsValue::String) } else { super::parse_primitive(&value, &type_name) };
                    return match parsed {
                        Some(cs) => continue_chain(Carried::Computed(cs), chain.links, None, source, frame, modules),
                        None => Err(Error::Unsupported(format!(
                            "'{name}' is a computed '{type_name}', and what follows it is read only from a live value"
                        ))),
                    };
                }
                Err(Error::Copy(copy)) if !chain.links.is_empty() => {
                    return continue_chain(Carried::Copy(copy), chain.links, None, source, frame, modules);
                }
                Err(not_found) => {
                    return through_type(&chain, name, type_args, None, not_found, source, frame, modules);
                }
            }
        }
        Root::Keyword(keyword) => {
            let not_found = Error::Message(format!("The name '{keyword}' does not exist in the current context"));
            let framework = instantiate::framework_name(keyword);
            return through_type(&chain, keyword, &[], framework, not_found, source, frame, modules);
        }
    };

    continue_chain(current, chain.links, origin, source, frame, modules)
}

/// A chain whose leading dotted segments name a type and whose next link is a static member
/// of it: `Ns.Type.Method(...)`, `TestGeneric<int, string>.static_i1`, `string.IsNullOrEmpty(s)`,
/// `System.Math.Max(a, b)`.
///
/// The type is looked for in C#'s order, which is `type_prefix`'s: the frame's own module
/// (nested, then the frame's namespaces), the `using` directives in force, then a fully
/// qualified name in any loaded module. A predefined keyword (`framework`) skips all of it:
/// `string` is `System.String` and the program cannot declare anything that shadows it.
/// Each generic segment is offered under its arity suffix, which is how metadata spells it.
#[allow(clippy::too_many_arguments)]
fn through_type(
    chain: &Chain,
    first: &str,
    first_type_args: &[TypeRef],
    framework: Option<&str>,
    not_found: Error,
    source: &str,
    frame: &FrameInfo,
    modules: &Modules,
) -> Result<Carried> {
    let mut segments: Vec<(String, Vec<TypeRef>)> = vec![(first.to_string(), first_type_args.to_vec())];
    for link in &chain.links {
        match link {
            Link::Member { name, type_args, .. } => segments.push((name.clone(), type_args.clone())),
            Link::Call { name, .. } => {
                segments.push((name.clone(), Vec::new()));
                break;
            }
            Link::Index { .. } => break,
        }
    }
    if segments.len() < 2 {
        return Err(not_found);
    }
    let names: Vec<String> = segments
        .iter()
        .map(|(n, a)| if a.is_empty() { n.clone() } else { format!("{n}`{}", a.len()) })
        .collect();
    // (module, type token, index of the first segment after the type)
    let found = match framework {
        Some(full) => modules.find_type(full).map(|(idx, _, td)| (idx, td, 1)),
        None => match super::type_prefix(&names, frame, modules)? {
            TypePrefix::Found { module, td, next } => Some((module, td, next)),
            TypePrefix::Ambiguous(sentence) => return Err(Error::Message(sentence)),
            TypePrefix::WholeChainIsAType(_) | TypePrefix::None => None,
        },
    };
    let Some((module_idx, td, next)) = found else { return Err(not_found) };
    let Some(module) = modules.get(module_idx) else { return Err(not_found) };
    let class = com_get!(module.raw, GetClassFromToken => ICorDebugClass, td)?;
    // The type's arguments are every argument written on the segments that named it,
    // outermost first: a nested generic type's parameter list is its enclosing type's
    // followed by its own, and `TestNested<int,string>.Nested<char,bool>` is four.
    let mut args = Vec::new();
    for (_, written) in &segments[..next] {
        for arg in written {
            args.push(instantiate::type_from_ast(arg, frame, modules)?);
        }
    }
    let ty = instantiate::instantiate(&class, &args, modules)?;
    // Everything up to and including the type is consumed; the link at `next - 1` is the
    // static member the chain names next. It is a *member* as often as a method —
    // `MethodCallTest2.member1.Calc2()` names a static field and then calls through it —
    // and reading only the call shape refused two of those.
    let start = next - 1;
    let mut kept = None;
    // The static the chain read first, where it may be showing an unrun initializer: the
    // same note a bare static name's walk keeps (`walk_chain`'s `origin`), so a null read
    // through `Type.field` grows the same sentence. Until 2026-10-26 this path dropped it,
    // and under `never` a throw through such a static was presented as the program's.
    let mut origin = None;
    let first = match chain.links.get(start) {
        Some(Link::Call { name, type_args, args, span, .. }) => {
            let quoted = span.slice(source).unwrap_or(name);
            call_on_type(&ty, Receiver::None, name, type_args, args, quoted, source, frame, modules, Some(&mut kept))?
        }
        Some(Link::Member { name, .. }) => match values::static_of_type(&ty, name, modules, Some(&frame.frame))
            .map_err(|e| {
                let owner = module.metadata.type_def_full_name(td).unwrap_or_default();
                super::static_read_refused(source, &owner, name, e)
            })? {
            Some(read) => {
                origin = read.may_be_uninitialised;
                Carried::Live(read.value)
            }
            None => match super::getter::read_static_of_type(&ty, name, modules, Some(&frame.frame)) {
                Some(read) => Carried::Live(read?),
                None => match literal_of_type(&ty, name, modules)? {
                    Some(constant) => Carried::Computed(constant),
                    // The type was found, so the name that does not resolve is the
                    // member, spelt as the user wrote the type: `'string' does not contain
                    // a definition for 'Nope'`, as C# and a call on the same type say it.
                    None => {
                        let written: Vec<&str> = segments[..next].iter().map(|(n, _)| n.as_str()).collect();
                        return Err(Error::Message(format!(
                            "'{}' does not contain a definition for '{name}'",
                            written.join(".")
                        )));
                    }
                },
            },
        },
        _ => return Err(not_found),
    };
    let rest: Vec<Link> = chain.links[start + 1..].to_vec();
    continue_chain_kept(first, rest, origin, source, frame, modules, kept)
}

/// A `const` field of a type or a base of it, as the value its metadata Constant row holds:
/// `int.MaxValue`, `double.Epsilon`, `long.MinValue`. A literal field has no storage -- the
/// compiler folds every use of it -- so `GetStaticFieldValue` has nothing to read, and the
/// constant is the only place the value is. Primitive and string constants only: one whose
/// declared type is not the constant's own (an enum-typed constant, stored as its
/// underlying integer) or a `null` reference is `None`, and the name does not resolve.
fn literal_of_type(ty: &ComPtr<ICorDebugType>, name: &str, modules: &Modules) -> Result<Option<CsValue>> {
    let mut current = Some(ty.clone());
    while let Some(t) = current {
        let Ok(class) = com_get!(t, GetClass => ICorDebugClass) else { return Ok(None) };
        let (module, token) = modules.for_class(&class)?;
        if let Some(value) = literal_field(&module.metadata, token, name)? {
            return Ok(Some(value));
        }
        current = com_get!(t, GetBase => ICorDebugType).ok();
    }
    Ok(None)
}

/// A `const` field declared by one TypeDef, as [`literal_of_type`] reads it; `None` when the
/// type declares no literal of that name or holds one this does not answer.
pub(super) fn literal_field(metadata: &crate::metadata::Metadata, td: u32, name: &str) -> Result<Option<CsValue>> {
    for fd in metadata.enum_fields(td)? {
        let f = metadata.field_props(fd)?;
        if f.attrs & fdLiteral == 0 || f.name != name {
            continue;
        }
        let Some((et, bytes)) = &f.constant else { return Ok(None) };
        // FIELD (0x06), then the declared type: a primitive is one byte, and anything else
        // is a type this does not answer.
        if f.signature.get(1).map(|&b| u32::from(b)) != Some(*et) {
            return Ok(None);
        }
        return Ok(constant_value(*et, bytes));
    }
    Ok(None)
}

/// A Constant row's blob (II.22.9) as a C# value, little-endian, by its element type.
fn constant_value(et: u32, b: &[u8]) -> Option<CsValue> {
    let n = |len: usize| b.get(..len);
    Some(match et {
        ELEMENT_TYPE_BOOLEAN => CsValue::Bool(*b.first()? != 0),
        ELEMENT_TYPE_CHAR => CsValue::Char(u16::from_le_bytes(n(2)?.try_into().ok()?)),
        ELEMENT_TYPE_I1 => CsValue::SByte(i8::from_le_bytes(n(1)?.try_into().ok()?)),
        ELEMENT_TYPE_U1 => CsValue::Byte(*b.first()?),
        ELEMENT_TYPE_I2 => CsValue::Short(i16::from_le_bytes(n(2)?.try_into().ok()?)),
        ELEMENT_TYPE_U2 => CsValue::UShort(u16::from_le_bytes(n(2)?.try_into().ok()?)),
        ELEMENT_TYPE_I4 => CsValue::Int(i32::from_le_bytes(n(4)?.try_into().ok()?)),
        ELEMENT_TYPE_U4 => CsValue::UInt(u32::from_le_bytes(n(4)?.try_into().ok()?)),
        ELEMENT_TYPE_I8 => CsValue::Long(i64::from_le_bytes(n(8)?.try_into().ok()?)),
        ELEMENT_TYPE_U8 => CsValue::ULong(u64::from_le_bytes(n(8)?.try_into().ok()?)),
        ELEMENT_TYPE_R4 => CsValue::Float(f32::from_le_bytes(n(4)?.try_into().ok()?)),
        ELEMENT_TYPE_R8 => CsValue::Double(f64::from_le_bytes(n(8)?.try_into().ok()?)),
        ELEMENT_TYPE_STRING => {
            let units: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            CsValue::String(String::from_utf16_lossy(&units))
        }
        _ => return None,
    })
}


fn continue_chain(
    current: Carried,
    links: Vec<Link>,
    origin: Option<UninitialisedStatic>,
    source: &str,
    frame: &FrameInfo,
    modules: &Modules,
) -> Result<Carried> {
    continue_chain_kept(current, links, origin, source, frame, modules, None)
}

/// [`continue_chain`], with the interpretation that built `current` when it is an object the
/// walk built ([`Carried::Built`]): `Enumerable.Range(1, 5).Where(...)` builds at its first
/// link, before the rest of the chain is walked.
///
/// **An object the interpretation built is an intermediate** (`EVALUATOR.md` section 8
/// question 8, stage 1): the iterator `Where` returns is handed to `Count` in the same
/// interpretation, on the same heap, and only a chain that *ends* at one is refused -- by
/// the type, with the sentence it always had, so `ToList()` at the end still refuses while
/// `.Count()`, `.Sum()`, `.First().Name` answer.
fn continue_chain_kept<'a>(
    current: Carried,
    links: Vec<Link>,
    origin: Option<UninitialisedStatic>,
    source: &str,
    frame: &'a FrameInfo,
    modules: &'a Modules,
    kept: Option<Kept<'a>>,
) -> Result<Carried> {
    continue_chain_typed(current, None, links, origin, source, frame, modules, kept)
}

/// [`continue_chain_kept`], knowing the **static type** of what it starts from where that is
/// known: a local's or a parameter's declared type, a cast's target (2026-10-25). C# looks a
/// member up on the static type (§12.8.7), and where that is an interface the member is the
/// interface's and the call dispatches through the interface map -- so `iterator.Current`, an
/// `IEnumerator` holding a compiler-generated iterator, is `IEnumerator.Current`, which the
/// iterator implements explicitly as `System.Collections.IEnumerator.Current` and which no
/// lookup by name on the iterator's own class could find. The static type is followed link by
/// link from declarations ([`static_step`]); where it is not an interface, or is not known,
/// the lookup is on the runtime type, as it always was.
#[allow(clippy::too_many_arguments)]
fn continue_chain_typed<'a>(
    mut current: Carried,
    mut static_ty: Option<ComPtr<ICorDebugType>>,
    links: Vec<Link>,
    origin: Option<UninitialisedStatic>,
    source: &str,
    frame: &'a FrameInfo,
    modules: &'a Modules,
    mut kept: Option<Kept<'a>>,
) -> Result<Carried> {
    let raw_frame = Some(&frame.frame);
    // Only the first link can be refused because the root read as a default; see the same
    // comment in `mod.rs`'s chain walk.
    let mut taken = 0usize;
    // Whether a `?.` or `?[` has been passed without short-circuiting: the answer is then
    // lifted to `T?` if it is a value type (§12.8.8).
    let mut conditional = false;
    let mut links = links.into_iter().peekable();
    while let Some(link) = links.next() {
        let note = if taken == 0 { origin.clone() } else { None };
        taken += 1;
        let link_conditional = match &link {
            Link::Member { null_conditional, .. } | Link::Index { null_conditional, .. } | Link::Call { null_conditional, .. } => *null_conditional,
        };
        if link_conditional {
            // **`?.` short-circuits the whole rest of the chain**: on a null receiver nothing
            // after it is read, called or indexed, and the answer is a null of the type the
            // rest would have had -- worked out from the receiver's type, not its value.
            if let Some(receiver) = null_receiver(&current, source, modules)? {
                let rest: Vec<Link> = std::iter::once(link).chain(links).collect();
                return short_circuited(&receiver, &rest, source, frame, modules);
            }
            conditional = true;
        }
        // The static type this link is bound on, and the one the *next* link is, worked out
        // from declarations before this one is taken.
        let static_here = static_ty.take();
        static_ty = match (&static_here, links.peek().is_some()) {
            (Some(ty), true) => static_step(ty, &link, source, frame, modules).ok().flatten(),
            _ => None,
        };
        // A value a cast boxed (`(object)5`, 2026-10-25): what follows runs on the value, as on
        // a computed one -- `ToString()` through the intrinsic, anything else refused by name.
        if let Carried::Typed { value: Some(v), type_name } = &current {
            if !type_name.ends_with('?') {
                current = Carried::Computed(v.clone());
            }
        }
        // A `T?` of a C# primitive (`(child?.i_child).HasValue`, 2026-10-31) is walked into as
        // the `Nullable<T>` copy it is, so its members are `Nullable<T>`'s own.
        if let Carried::Typed { value, type_name } = &current {
            if type_name.strip_suffix('?').and_then(cs_type).is_some_and(|t| !matches!(t, CsType::String | CsType::Null)) {
                current = Carried::Copy(lifted_copy(value.clone(), type_name, frame, modules)?);
            }
        }
        // A parenthesised null-conditional chain's answer (`Root::Group`) has nothing more to
        // read from it: a null of a class is C#'s null dereference, a `T?` of anything else is
        // a struct this does not walk into.
        if let Carried::Typed { value, type_name } = &current {
            return Err(match (value, type_name.ends_with('?')) {
                (None, false) => Error::null_reference(),
                _ => Error::Unsupported(format!(
                    "'{source}' is not evaluated: a member of the computed '{type_name}' a null-conditional access answered is not read"
                )),
            });
        }
        match link {
            Link::Member { name, type_args, null_conditional: _ } => {
                // A member of an object the previous link built, in its interpretation.
                if let Carried::Built { value, ty, type_name, .. } = &current {
                    let (value, ty, type_name) = (value.clone(), ty.clone(), type_name.clone());
                    current = built_member(value, &ty, &type_name, &name, &type_args, source, frame, modules, &mut kept)?;
                    continue;
                }
                // A member of a struct copy: read from the copy, as `byName["unit"].X` reads
                // the field of the struct the lookup returned -- a field, or since 2026-10-24 a
                // property whose getter is interpreted against the copy (`sorted._set.Min.Key`).
                if let Carried::Copy(copy) = &current {
                    current = match super::getter::copy_member(copy, &name, modules, raw_frame) {
                        Ok(v) => Carried::Live(v),
                        Err(Error::Synthetic { value, type_name }) => {
                            let parsed = if type_name == "string" { super::string_literal(&value).map(CsValue::String) } else { super::parse_primitive(&value, &type_name) };
                            match parsed {
                                Some(cs) => Carried::Computed(cs),
                                None if links.peek().is_some() => {
                                    return Err(Error::Unsupported(format!(
                                        "'{name}' is a computed '{type_name}', and what follows it is read only from a live value"
                                    )))
                                }
                                None => return Err(Error::Synthetic { value, type_name }),
                            }
                        }
                        Err(Error::Copy(inner)) => Carried::Copy(inner),
                        Err(e) => return Err(e),
                    };
                    continue;
                }
                // A computed string's `Length`: its UTF-16 length, as `String.Length` counts.
                if let (Carried::Computed(CsValue::String(text)), "Length") = (&current, name.as_str()) {
                    current = Carried::Computed(CsValue::Int(text.encode_utf16().count() as i32));
                    continue;
                }
                let Carried::Live(value) = &current else {
                    return Err(Error::Unsupported(format!(
                        "'{name}' is read from a computed value, and only a live value has members"
                    )));
                };
                if !type_args.is_empty() {
                    return Err(Error::Message(format!(
                        "'{name}' is a member of a value, and a member cannot take type arguments"
                    )));
                }
                if name == "Length" {
                    if let Some(n) = super::explained(values::array_length(value), &note)? {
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
                // A property of the static type, where that is an interface: its getter,
                // dispatched on the value (2026-10-25).
                if let Some(iface) = static_here.as_ref().filter(|t| is_interface(t, modules)) {
                    if !values::is_null_reference(value) {
                        let getter = format!("get_{name}");
                        if let Some(level) = interface_declaring(iface, &getter, true, modules) {
                            let quoted = format!("{}.{name}", type_display_name(&level, modules));
                            current = call_on_type(&level, Receiver::Instance(value.clone()), &getter, &[], &[], &quoted, source, frame, modules, Some(&mut kept))?;
                            if !matches!(current, Carried::Built { .. }) {
                                kept = None;
                            }
                            continue;
                        }
                    }
                }
                current = match values::member(value, &name, modules, raw_frame) {
                    Ok(v) => Carried::Live(v),
                    // `noneInt.Value.ToString()`: the member's throw is the answer (2026-10-31).
                    Err(thrown @ Error::Thrown(_)) => return Err(thrown),
                    Err(no_field) => match super::getter::read_instance(value, &name, modules, raw_frame) {
                        Some(Ok(v)) => Carried::Live(v),
                        Some(Err(Error::Synthetic { value, type_name })) => {
                            // A string the getter built arrives rendered, as a C# literal.
                            let parsed = if type_name == "string" { super::string_literal(&value).map(CsValue::String) } else { super::parse_primitive(&value, &type_name) };
                            match parsed {
                                Some(cs) => Carried::Computed(cs),
                                // The answer only when nothing follows it: a member after it
                                // is refused, never dropped (`Kind.Length` answered "polygon"
                                // until 2026-10-24).
                                None if links.peek().is_some() => {
                                    return Err(Error::Unsupported(format!(
                                        "'{name}' is a computed '{type_name}', and what follows it is read only from a live value"
                                    )))
                                }
                                None => return Err(Error::Synthetic { value, type_name }),
                            }
                        }
                        Some(Err(Error::Copy(copy))) => Carried::Copy(copy),
                        Some(Err(e)) => return Err(e),
                        None => return Err(super::grown(no_field, &note)),
                    },
                };
            }
            Link::Index { args, span, null_conditional: _ } => {
                let quoted = span.slice(source).unwrap_or_default();
                // An element of an array the previous link built, or its indexer.
                if let Carried::Built { value, ty, type_name, .. } = &current {
                    let (value, ty, type_name) = (value.clone(), ty.clone(), type_name.clone());
                    let mut evaluated = Vec::with_capacity(args.len());
                    for expr in &args {
                        evaluated.push(argument(expr, source, frame, modules)?);
                    }
                    current = built_index(value, &ty, &type_name, evaluated, quoted, source, frame, modules, &mut kept)?;
                    continue;
                }
                // A struct copy's indexer: a call with the copy as its receiver (2026-10-24).
                if let Carried::Copy(copy) = &current {
                    let copy = copy.clone();
                    let mut evaluated = Vec::with_capacity(args.len());
                    for expr in &args {
                        evaluated.push(argument(expr, source, frame, modules)?);
                    }
                    current = indexer_call(CallThis::Copy(copy), evaluated, quoted, source, frame, modules, None)?;
                    continue;
                }
                let Carried::Live(value) = &current else {
                    return Err(Error::Unsupported(
                        "a computed value cannot be indexed".to_string(),
                    ));
                };
                let value = value.clone();
                // The arguments first, and once: `a[i1 + i4]` is the same read as `a[5]`
                // whether the receiver turns out to index by position or by indexer, and
                // an argument that cannot be evaluated is the better thing to report.
                let mut evaluated = Vec::with_capacity(args.len());
                for expr in &args {
                    evaluated.push(argument(expr, source, frame, modules).map_err(|e| match e {
                        Error::Unsupported(m) if m.is_empty() => Error::Unsupported(format!(
                            "'{quoted}' is not evaluated: its index '{}' is not evaluated",
                            expr.span.slice(source).unwrap_or_default()
                        )),
                        other => other,
                    })?);
                }
                // An index a null-conditional access computed is an `int?`, and an array's
                // index converts from it only explicitly: C#'s CS0266.
                if values::array_length(&value).ok().flatten().is_some() {
                    if let Some(lifted) = evaluated.iter().find(|a| matches!(a.value, Carried::Typed { .. }) && a.type_name.ends_with('?')) {
                        return Err(Error::Message(format!(
                            "Cannot implicitly convert type '{}' to 'int'. An explicit conversion exists (are you missing a cast?)",
                            lifted.type_name
                        )));
                    }
                }
                let by_position = match positions(&evaluated, frame, modules) {
                    Some(indices) => super::explained(values::element_by_position(&value, &indices, modules), &note)?,
                    None => None,
                };
                // A keyed collection view answers the lookups it can make exactly (2026-10-25).
                let by_position = match by_position {
                    None => super::explained(view_lookup(&value, &evaluated, frame, modules), &note)?,
                    found => found,
                };
                current = match by_position {
                    Some(element) => Carried::Live(element),
                    None => {
                        let built = indexer_call(CallThis::Live(value.clone()), evaluated, quoted, source, frame, modules, None);
                        super::explained(built, &note)?
                    }
                };
            }
            Link::Call { name, type_args, args, null_conditional: _, span } => {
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
                    Carried::Lambda(_) => return Err(Error::Message(LAMBDA_IS_NOT_A_VALUE.to_string())),
                    Carried::Live(value) => {
                        // A call through a null: the program's NullReferenceException, grown
                        // by the root's doubt where the null is a static that may not have
                        // been initialised (as a member read through it already was).
                        if values::is_null_reference(value) {
                            return Err(super::grown(Error::null_reference(), &note));
                        }
                        let peeled = values::peel(value)?;
                        // A method of the static type, where that is an interface: bound on
                        // the interface, dispatched on the value (2026-10-25).
                        let on = static_here
                            .as_ref()
                            .filter(|t| is_interface(t, modules))
                            .and_then(|iface| interface_declaring(iface, &name, false, modules))
                            .unwrap_or(peeled.ty);
                        call_on_type(
                            &on,
                            Receiver::Instance(value.clone()),
                            &name,
                            &type_args,
                            &args,
                            quoted,
                            source,
                            frame,
                            modules,
                            Some(&mut kept),
                        )?
                    }
                    // `7.ToString()`, and `Calc2().ToString()` on the int a call just
                    // returned: there is no object in the debuggee to dispatch on, so only
                    // an intrinsic can answer, and it answers from the value we hold.
                    Carried::Computed(value) => {
                        if matches!(value, CsValue::Null) {
                            return Err(Error::null_reference());
                        }
                        match (name.as_str(), args.is_empty() && type_args.is_empty()) {
                            ("ToString", true) => match super::intrinsic::primitive_to_string(value) {
                                Some(text) => Carried::Computed(CsValue::String(text)),
                                None => {
                                    return Err(Error::Message(
                                        values::NULL_REFERENCE.to_string(),
                                    ))
                                }
                            },
                            // Any other method of a number, a `bool`, a `char` or a `decimal`
                            // (2026-10-26): bound on its framework struct (`System.Int32`) and
                            // its CoreLib body interpreted with the value as `this`, as a method
                            // of a struct copy is -- `n.CompareTo(5)`, `n.Equals(9)`,
                            // `n.GetHashCode()`. Nothing is made or run in the program; a body
                            // that reaches a JIT placeholder is refused by its name as anywhere.
                            _ => match computed_receiver_type(value, modules) {
                                Some(ty) => call_on_type(
                                    &ty,
                                    Receiver::Computed(value.clone()),
                                    &name,
                                    &type_args,
                                    &args,
                                    quoted,
                                    source,
                                    frame,
                                    modules,
                                    Some(&mut kept),
                                )?,
                                None => {
                                    return Err(Error::Unsupported(format!(
                                        "'{quoted}' is not evaluated: '{name}' would have to run against a \
                                         computed {}, and only ToString() is answered without the debuggee",
                                        value.ty().name()
                                    )))
                                }
                            },
                        }
                    }
                    Carried::Void => {
                        return Err(Error::Message(format!(
                            "'{quoted}' is not evaluated: the receiver returns no value"
                        )))
                    }
                    // Refused above, before the link was matched.
                    Carried::Typed { .. } => return Err(Error::State("a null-conditional answer reached a call".into())),
                    // A struct copy the evaluation holds (2026-10-24): bound on its type and run
                    // with the copy as `this`, taken back into the call's interpretation.
                    Carried::Copy(copy) => call_on_type(
                        &copy.ty.clone(),
                        Receiver::Copy(copy.clone()),
                        &name,
                        &type_args,
                        &args,
                        quoted,
                        source,
                        frame,
                        modules,
                        Some(&mut kept),
                    )?,
                    // `nums.Where(...).Count()`: the call runs in the interpretation that built
                    // its receiver, on its heap.
                    Carried::Built { value, ty, type_name, .. } => call_on_type(
                        &ty.clone(),
                        Receiver::Built { value: value.clone(), ty: ty.clone(), type_name: type_name.clone() },
                        &name,
                        &type_args,
                        &args,
                        quoted,
                        source,
                        frame,
                        modules,
                        Some(&mut kept),
                    )?,
                };
            }
        }
        // The kept interpretation lives exactly as long as an object of its own is in hand.
        if !matches!(current, Carried::Built { .. }) {
            kept = None;
        }
    }
    // A chain that ends at an object its interpretation built is refused by the type.
    if let Carried::Built { lead, type_name, .. } = &current {
        return Err(built_refusal(lead, type_name));
    }
    drop(kept);
    Ok(if conditional { lifted(current, frame, modules) } else { current })
}

/// `built.Member`: a member of an object the previous link built, read in the interpretation
/// that built it. An array's `Length` is its element count; a property is its getter, called
/// with the object as `this` exactly as a method of it is; a field of a built object is not
/// read (nothing asks for one, and it would show state only this evaluation wrote).
#[allow(clippy::too_many_arguments)]
fn built_member<'a>(
    value: cil::Value,
    ty: &ComPtr<ICorDebugType>,
    type_name: &str,
    name: &str,
    type_args: &[TypeRef],
    source: &str,
    frame: &'a FrameInfo,
    modules: &'a Modules,
    kept: &mut Option<Kept<'a>>,
) -> Result<Carried> {
    if !type_args.is_empty() {
        return Err(Error::Message(format!("'{name}' is a member of a value, and a member cannot take type arguments")));
    }
    if name == "Length" && super::memory::is_array(ty) {
        let Some(k) = kept.as_ref() else { return Err(Error::State("a built array outlived its interpretation".into())) };
        if let Some(items) = k.interpreter.built_elements(&value) {
            return Ok(Carried::Computed(CsValue::Int(items.len() as i32)));
        }
    }
    let getter = format!("get_{name}");
    let has_getter = candidates_on_type(ty, &getter, modules).iter().any(|c| !c.is_static && c.shape.is_empty() && c.method_arity == 0);
    if !has_getter {
        return Err(Error::Unsupported(format!(
            "'{source}' is not evaluated: '{name}' is not a property of the '{type_name}' this evaluation built, and a field of an object like that is not read"
        )));
    }
    call_on_type(
        ty,
        Receiver::Built { value, ty: ty.clone(), type_name: type_name.to_string() },
        &getter,
        &[],
        &[],
        source,
        source,
        frame,
        modules,
        Some(kept),
    )
}

/// `built[i]`: an element of an array the previous link built, else the indexer of the
/// object, called in the interpretation that built it.
#[allow(clippy::too_many_arguments)]
fn built_index<'a>(
    value: cil::Value,
    ty: &ComPtr<ICorDebugType>,
    type_name: &str,
    args: Vec<Arg>,
    quoted: &str,
    source: &str,
    frame: &'a FrameInfo,
    modules: &'a Modules,
    kept: &mut Option<Kept<'a>>,
) -> Result<Carried> {
    if super::memory::is_array(ty) {
        let Some(position) = positions(&args, frame, modules).filter(|p| p.len() == 1).map(|p| p[0]) else {
            return Err(Error::Unsupported(format!(
                "'{quoted}' is not evaluated: an array this evaluation built is indexed only by one integer"
            )));
        };
        let element_ty = com_get!(ty, GetFirstTypeParameter => ICorDebugType)?;
        let declared = types::type_name(&element_ty, modules)?;
        let Some(k) = kept.as_mut() else { return Err(Error::State("a built array outlived its interpretation".into())) };
        let Some(items) = k.interpreter.built_elements(&value) else {
            return Err(Error::State("a built array is not an array".into()));
        };
        let Some(element) = usize::try_from(position).ok().and_then(|i| items.get(i)).cloned() else {
            // The program's `ldelem` would raise it: a throw (section 8 question 4), with no object.
            return Err(Error::thrown("System.IndexOutOfRangeException", "Index was outside the bounds of the array.", None));
        };
        let lead = format!("'{quoted}' is not evaluated: ");
        return carry_value(element, &declared, &lead, k);
    }
    indexer_call(CallThis::Built(value), args, quoted, source, frame, modules, Some((ty, type_name, kept)))
}

/// A value the interpretation holds, read at the type `declared` names: what an element of a
/// built array is carried as. An object built in turn stays [`Carried::Built`].
fn carry_value(value: cil::Value, declared: &str, lead: &str, k: &mut Kept<'_>) -> Result<Carried> {
    use cil::Memory;
    // A box is read at what it holds, not at the `object` an element is declared as.
    let boxed_as = boxed_type_name(&k.interpreter, &mut k.memory, &value);
    let declared = boxed_as.as_deref().unwrap_or(declared);
    let value = k.interpreter.box_contents(&value).unwrap_or(value);
    if let Some(ty) = k.interpreter.built_type(&value) {
        let type_name = k.memory.describe_type(ty);
        let live = k.memory.live_type(ty).map_err(|e| Error::Unsupported(format!("{lead}{e}")))?;
        return Ok(Carried::Built { value, ty: live, type_name, lead: lead.to_string() });
    }
    Ok(match value {
        cil::Value::Obj(r) => match k.memory.value_of(r) {
            Some(live) => Carried::Live(live.clone()),
            // A null element is a null of the element type: `new string[2][0]` is a null
            // `string`.
            None => Carried::Typed { value: None, type_name: declared.to_string() },
        },
        cil::Value::Str(text) => Carried::Computed(CsValue::String(text)),
        other => match cs_type(declared).and_then(|t| super::intrinsic::as_primitive(t, &other)) {
            Some(cs) => Carried::Computed(cs),
            None => match k.memory.decimal_of(&other) {
                Some(d) => Carried::Computed(CsValue::Decimal(d)),
                None => match k.memory.struct_copy(&other).map_err(|e| Error::Unsupported(format!("{lead}{e}")))? {
                    Some(copy) => Carried::Copy(copy),
                    None => return Err(Error::Unsupported(format!("{lead}it returns a '{declared}', which is not rendered yet"))),
                },
            },
        },
    })
}

// =========================================================================================
// Null-conditional access (C# §12.8.8, §12.8.13)
// =========================================================================================

/// The answer of a null-conditional chain that did not short-circuit, at its C# type: a
/// value of a value type is lifted to `T?` -- `child?.i_child` is the `int?` 402, and
/// `array1?.Length` an `int?` -- while a reference (`conditional_access?.member`), a string
/// and a `Nullable<T>` the program holds are already what the chain's type says.
///
/// A struct or an enum the program holds stays the live value it is, typed as itself rather
/// than as `S?`: lifting it would turn an expandable value into a line of text, and a
/// `Nullable<S>` with a value shows the same fields.
fn lifted(current: Carried, frame: &FrameInfo, modules: &Modules) -> Carried {
    match current {
        Carried::Computed(v) if !matches!(v, CsValue::String(_) | CsValue::Null) => {
            let type_name = format!("{}?", v.ty().name());
            Carried::Typed { value: Some(v), type_name }
        }
        Carried::Live(value) if !values::is_null_reference(&value) => match super::primitive_of(&value, modules, frame) {
            Some(cs) if !matches!(cs, CsValue::String(_) | CsValue::Null) => {
                let type_name = format!("{}?", cs.ty().name());
                Carried::Typed { value: Some(cs), type_name }
            }
            _ => Carried::Live(value),
        },
        other => other,
    }
}

/// The static type of a null the next `?.` or `?[` would read through, or `None` when the
/// receiver is not null. A live null carries the type it was declared as (a local's, a
/// field's), which is what C# types the rest of the chain from.
fn null_receiver(current: &Carried, source: &str, modules: &Modules) -> Result<Option<ComPtr<ICorDebugType>>> {
    match current {
        Carried::Live(v) if values::is_null_reference(v) => Ok(Some(values::peel(v)?.ty)),
        Carried::Computed(CsValue::Null) => Err(Error::Unsupported(format!(
            "'{source}' is not evaluated: it short-circuits on a null a call returned, whose declared type is not carried, so the type of the null it answers is not known"
        ))),
        Carried::Typed { value: None, type_name } if !type_name.ends_with('?') => match named_type_of(type_name, modules) {
            Some(ty) => Ok(Some(ty)),
            None => Err(Error::Unsupported(format!(
                "'{source}' is not evaluated: it short-circuits on a null '{type_name}', which is not a type this can name again"
            ))),
        },
        _ => Ok(None),
    }
}

/// `?.` on a null: nothing after it is evaluated -- not a member, an index, an argument or a
/// call -- and the answer is a null of the type the rest of the chain has, lifted to `T?`
/// for a value type. The type is worked out from the receiver's static type by the members'
/// declarations (a field's type, a property's or a method's return type), as the compiler
/// works it out.
fn short_circuited(receiver: &ComPtr<ICorDebugType>, rest: &[Link], source: &str, frame: &FrameInfo, modules: &Modules) -> Result<Carried> {
    let mut ty = receiver.clone();
    let mut links = rest.iter().peekable();
    while let Some(link) = links.next() {
        match static_step(&ty, link, source, frame, modules)? {
            Some(next) => ty = next,
            None if links.peek().is_none() => return Ok(Carried::Void),
            None => return Err(Error::Message(format!("'{source}' is not evaluated: the receiver returns no value"))),
        }
    }
    Ok(Carried::Typed { value: None, type_name: lifted_type_name(&ty, modules)? })
}

/// A type's C# name, with `?` added when it is a value type that is not already nullable.
fn lifted_type_name(ty: &ComPtr<ICorDebugType>, modules: &Modules) -> Result<String> {
    let name = types::type_name(ty, modules)?;
    let mut et = 0u32;
    com_call!(ty, GetType, &mut et)?;
    let value_type = et == ELEMENT_TYPE_VALUETYPE || (types::is_primitive(et) && et != ELEMENT_TYPE_STRING);
    Ok(if value_type && !name.ends_with('?') { format!("{name}?") } else { name })
}

/// The type whose members a value of `ty` has: its own for a class or struct, the framework
/// class for a C# primitive and a string, `System.Array` for an array.
pub(super) fn class_type_public(ty: &ComPtr<ICorDebugType>, modules: &Modules) -> Result<ComPtr<ICorDebugType>> {
    class_type(ty, modules)
}

fn class_type(ty: &ComPtr<ICorDebugType>, modules: &Modules) -> Result<ComPtr<ICorDebugType>> {
    let mut et = 0u32;
    com_call!(ty, GetType, &mut et)?;
    let framework = match et {
        ELEMENT_TYPE_CLASS | ELEMENT_TYPE_VALUETYPE => return Ok(ty.clone()),
        ELEMENT_TYPE_SZARRAY | ELEMENT_TYPE_ARRAY => Some("System.Array"),
        other => types::keyword(other).and_then(instantiate::framework_name),
    };
    match framework {
        Some(full) => instantiate::named_type(full, modules),
        None => Ok(ty.clone()),
    }
}

/// One link of a short-circuited chain, typed rather than evaluated: the type it hands on,
/// or `None` for a call that returns nothing. A link that names nothing is refused with
/// C#'s own sentence; one whose type depends on arguments that are not evaluated -- two
/// overloads of one arity returning different types -- is refused by name.
fn static_step(ty: &ComPtr<ICorDebugType>, link: &Link, source: &str, frame: &FrameInfo, modules: &Modules) -> Result<Option<ComPtr<ICorDebugType>>> {
    let lead = format!("'{source}' is not evaluated: it short-circuits to null, and ");
    let mut et = 0u32;
    com_call!(ty, GetType, &mut et)?;
    let is_array = et == ELEMENT_TYPE_SZARRAY || et == ELEMENT_TYPE_ARRAY;
    let shown = types::type_name(ty, modules).unwrap_or_default();
    let classed = class_type(ty, modules)?;
    match link {
        Link::Member { name, type_args, .. } => {
            if !type_args.is_empty() {
                return Err(Error::Message(format!("'{name}' is a member of a value, and a member cannot take type arguments")));
            }
            if is_array && name == "Length" {
                return instantiate::named_type("System.Int32", modules).map(Some);
            }
            for (t, _, module_idx, td) in values::hierarchy(&classed, modules)? {
                let Some(module) = modules.get(module_idx) else { continue };
                let class_inst = types::type_parameters(&t).unwrap_or_default();
                for fd in module.metadata.enum_fields(td)? {
                    let f = module.metadata.field_props(fd)?;
                    if f.name == *name {
                        let mut pos = 1usize; // FIELD (0x06), then the type
                        return instantiate::type_from_sig(module, &f.signature, &mut pos, &class_inst, &[], modules).map(Some);
                    }
                }
                let getters = declared_on(&t, &format!("get_{name}"), modules).unwrap_or_default();
                if let Some(getter) = getters.iter().find(|c| c.shape.is_empty() && c.method_arity == 0 && !c.is_static) {
                    return return_type(getter, &[], modules);
                }
            }
            Err(Error::Message(format!(
                "'{shown}' does not contain a definition for '{name}' and no accessible extension method '{name}' accepting a first argument of type '{shown}' could be found"
            )))
        }
        Link::Index { args, .. } => {
            if is_array {
                return Ok(Some(com_get!(ty, GetFirstTypeParameter => ICorDebugType)?));
            }
            let getter = indexer_getter(&classed, modules);
            let all = candidates_on_type(&classed, &getter, modules);
            if all.is_empty() {
                return Err(Error::Message(format!("Cannot apply indexing with [] to an expression of type '{shown}'")));
            }
            let fitting: Vec<&Candidate> = all.iter().filter(|c| !c.is_static && c.shape.len() == args.len()).collect();
            one_return_type(&fitting, &[], &lead, "indexer", args.len(), modules)
        }
        Link::Call { name, type_args, args, .. } => {
            let all = candidates_on_type(&classed, name, modules);
            if all.is_empty() {
                return Err(if extension_candidates(name, frame, modules).is_empty() {
                    Error::Message(format!(
                        "'{shown}' does not contain a definition for '{name}' and no accessible extension method '{name}' accepting a first argument of type '{shown}' could be found"
                    ))
                } else {
                    Error::Unsupported(format!("{lead}'{name}' is an extension method, whose result type is not worked out without binding its arguments"))
                });
            }
            let mut method_inst = Vec::with_capacity(type_args.len());
            for written in type_args {
                method_inst.push(instantiate::type_from_ast(written, frame, modules)?);
            }
            let fitting: Vec<&Candidate> = all.iter().filter(|c| c.shape.len() == args.len() && c.method_arity == type_args.len()).collect();
            if let [only] = fitting.as_slice() {
                if only.is_static {
                    return Err(Error::Message(format!(
                        "Member '{}.{name}()' cannot be accessed with an instance reference; qualify it with a type name instead",
                        only.declaring
                    )));
                }
            }
            one_return_type(&fitting, &method_inst, &lead, name, args.len(), modules)
        }
    }
}

/// The one return type every fitting overload agrees on.
fn one_return_type(
    fitting: &[&Candidate],
    method_inst: &[ComPtr<ICorDebugType>],
    lead: &str,
    what: &str,
    arity: usize,
    modules: &Modules,
) -> Result<Option<ComPtr<ICorDebugType>>> {
    let Some(first) = fitting.first() else {
        return Err(Error::Message(format!("{lead}no overload of '{what}' takes {arity} arguments")));
    };
    let ty = return_type(first, method_inst, modules)?;
    let name = |t: &Option<ComPtr<ICorDebugType>>| t.as_ref().map(|t| types::type_name(t, modules).unwrap_or_default());
    for other in &fitting[1..] {
        if name(&return_type(other, method_inst, modules)?) != name(&ty) {
            return Err(Error::Unsupported(format!(
                "{lead}its overloads of '{what}' taking {arity} arguments return different types, so which one it would have bound is not decided without its arguments, which C# does not evaluate here"
            )));
        }
    }
    Ok(ty)
}

/// A method's declared return type under the candidate's class arguments and the method
/// arguments written; `None` for `void`.
fn return_type(candidate: &Candidate, method_inst: &[ComPtr<ICorDebugType>], modules: &Modules) -> Result<Option<ComPtr<ICorDebugType>>> {
    if types::returns_void(&candidate.signature) {
        return Ok(None);
    }
    let module = modules.get(candidate.module_idx).ok_or_else(|| Error::State("module went away".into()))?;
    let sig = &candidate.signature;
    // II.23.2.1: the calling convention, a generic parameter count if GENERIC, the
    // parameter count, then the return type.
    let mut pos = 1usize;
    if sig.first().is_some_and(|cc| cc & 0x10 != 0) {
        types::compressed_at(sig, &mut pos);
    }
    types::compressed_at(sig, &mut pos);
    instantiate::type_from_sig(module, sig, &mut pos, &candidate.class_args, method_inst, modules).map(Some)
}

// =========================================================================================
// Binding one call
// =========================================================================================

/// A struct copy the evaluation holds as an argument (2026-10-24): typed as the struct it
/// copies, assignable to what that type is (its own type and the interfaces it declares) and,
/// since 2026-10-25, to `System.ValueType` and `object`, which it reaches boxed in the call's
/// interpretation ([`boxing_for`]); otherwise passed as the `Value::Struct` it was.
fn copy_arg(copy: values::StructCopy, modules: &Modules) -> Arg {
    let type_name = types::type_name(&copy.ty, modules).unwrap_or_else(|_| copy.type_name.clone());
    let assignable_to = boxing_targets(&copy.ty, modules);
    Arg { type_name, assignable_to, ty: Some(copy.ty.clone()), value: Carried::Copy(copy), constant: false, declared: Declared::Unasked }
}

/// How the call named its receiver, which C# treats as three different situations.
enum Receiver {
    /// `x.M()`: written by the user, so a static `M` is CS0176.
    Instance(ComPtr<ICorDebugValue>),
    /// `M()` inside an instance method: `this` is available and a static `M` is fine.
    Implicit(Option<ComPtr<ICorDebugValue>>),
    /// `T.M()`: no instance at all, so a non-static `M` is CS0120.
    None,
    /// `copy.M()` on a struct copy the evaluation holds: written by the user, as `Instance`.
    Copy(values::StructCopy),
    /// `x.Where(...).M()`: an object the previous link built, with its type and the name a
    /// message spells it by; written by the user, as `Instance`.
    Built { value: cil::Value, ty: ComPtr<ICorDebugType>, type_name: String },
    /// `n.CompareTo(5)` on a C# primitive the evaluation holds (2026-10-26), bound on its
    /// framework struct; written by the user, as `Instance`.
    Computed(CsValue),
}

impl Receiver {
    fn into_this(self) -> CallThis {
        match self {
            Receiver::Instance(v) | Receiver::Implicit(Some(v)) => CallThis::Live(v),
            Receiver::Copy(copy) => CallThis::Copy(copy),
            Receiver::Built { value, .. } => CallThis::Built(value),
            Receiver::Computed(value) => CallThis::Computed(value),
            Receiver::Implicit(None) | Receiver::None => CallThis::None,
        }
    }
}

/// What a bound call runs against.
enum CallThis {
    None,
    Live(ComPtr<ICorDebugValue>),
    /// A struct copy the evaluation holds (2026-10-24), taken back into the call's
    /// interpretation (`DebuggeeMemory::import`), as a getter on it is (`getter::This::Copy`).
    Copy(values::StructCopy),
    /// An object the previous link of the chain built, in the interpretation that built it
    /// ([`Kept`]).
    Built(cil::Value),
    /// A C# primitive the evaluation holds, as its framework struct's `this` (2026-10-26).
    Computed(CsValue),
}

/// The framework struct a C# primitive's methods are declared on (`System.Int32` for an
/// `int`), for a call on one the evaluation holds. `None` for a `string` (a class the
/// evaluation holds as text, whose calls are not this) and `null`.
fn computed_receiver_type(value: &CsValue, modules: &Modules) -> Option<ComPtr<ICorDebugType>> {
    match value {
        CsValue::Null => None,
        // A string the evaluation holds (a literal, a concatenation, a call's answer): bound on
        // `System.String` and its CoreLib body interpreted with the string as `this`, as the
        // interpreter runs a string it built (2026-11-02; `"abc".ToUpper()` was refused,
        // "only ToString() is answered", found by the compiler sweep's `strings` set).
        CsValue::String(_) => instantiate::named_type("System.String", modules).ok(),
        _ => instantiate::named_type(instantiate::framework_name(value.ty().name())?, modules).ok(),
    }
}

/// A method the binder is considering.
struct Candidate {
    module_idx: usize,
    token: u32,
    is_static: bool,
    /// `specialname`: what makes `op_Addition` an operator rather than a method that
    /// happens to be called that (ECMA-335 II.10.3.2).
    special_name: bool,
    signature: Vec<u8>,
    /// Parameter types as C# names, with the declaring type's arguments substituted and
    /// the method's own generic parameters as `!!0`, `!!1`… placeholders — the one
    /// vocabulary shared with an argument's `describe`d type and with `CsType::name`.
    shape: Vec<String>,
    /// The declaring type, spelt the way a message should spell it.
    declaring: String,
    /// The declaring type's arguments, live, for the instantiation the body runs under.
    class_args: Vec<ComPtr<ICorDebugType>>,
    /// The same as names, for rendering the signature.
    class_names: Vec<String>,
    /// How many type parameters the method itself declares.
    method_arity: usize,
    /// An `[Extension]` method: static, and the receiver is its first argument.
    extension: bool,
}

/// A candidate with its method type arguments settled — written, or inferred — so that
/// its parameters are concrete names applicability can be asked about.
struct Bound<'a> {
    candidate: &'a Candidate,
    params: Vec<String>,
    method_args: Vec<ComPtr<ICorDebugType>>,
    method_names: Vec<String>,
    /// Per parameter: how many parameters *its* delegate type takes, or `None` where the
    /// parameter is not a delegate. This is what makes a lambda argument applicable to one
    /// overload and not another -- `Enumerable.Where` declares both `Func<T, bool>` and
    /// `Func<T, int, bool>`, and `n => n > 3` fits exactly one of them.
    param_delegate_arity: Vec<Option<usize>>,
    /// The form the candidate is considered in (C# §12.6.4.2). In the expanded form `params`
    /// above is the *expanded* list -- the fixed parameters, then the `params` parameter's
    /// element type once per argument gathered -- so applicability and betterness read it as
    /// they read any other parameter list.
    form: Form,
}

/// What a C# `params` parameter gathers its arguments into: an array (`[ParamArray]`), or one
/// of the two spans C# 13's params collections added (`[ParamCollection]`), which CoreLib
/// declares beside most of its array overloads since .NET 9.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParamsKind {
    Array,
    ReadOnlySpan,
    Span,
}

/// The form a candidate is applicable in (C# §12.6.4.2). A method with a `params` parameter is
/// tried in its **normal form** first -- the collection itself passed, `Sum(numbers)`,
/// `Sum(null)` -- and in its **expanded form** only where the normal form does not apply.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Form {
    Normal,
    /// The normal form, applicable only through a conversion of the last argument to the
    /// `params` collection that this binder does not carry (an array to a span, a `string`
    /// to a `ReadOnlySpan<char>`, a user-defined conversion): C# calls the method with the
    /// one argument converted, so the expanded form -- the argument as one *element* --
    /// would be another call. It takes part in resolution as applicable, and is refused
    /// with this sentence where it is the one chosen.
    Converted(String),
    /// The expanded form: the arguments from `fixed` on are gathered into a `collection`
    /// (`int[]`, `System.ReadOnlySpan<object>`) of `element`s, as the compiler emits at the
    /// call site, and the method is called with that.
    Expanded { fixed: usize, element: String, collection: String, kind: ParamsKind },
}

/// The element type and the kind of a `params` parameter's collection type, as it is
/// rendered (`int[]`, `System.ReadOnlySpan<!!0>`). `None` for a collection this does not
/// gather -- C# 13 also allows `IEnumerable<T>`, `List<T>` and any type with a collection
/// initialiser, which the compiler builds by calls of its own -- and for a name that is not
/// a collection at all.
fn params_collection(name: &str) -> Option<(String, ParamsKind)> {
    if let Some((element, 1)) = split_array(name) {
        return Some((element.to_string(), ParamsKind::Array));
    }
    match split_generic(name)? {
        ("System.ReadOnlySpan", args) if args.len() == 1 => Some((args[0].to_string(), ParamsKind::ReadOnlySpan)),
        ("System.Span", args) if args.len() == 1 => Some((args[0].to_string(), ParamsKind::Span)),
        _ => None,
    }
}

/// A declared parameter list in the expanded form of its last, `params`, parameter for `count`
/// gathered arguments, with the form that says so. `None` where the last parameter is not a
/// collection [`params_collection`] knows.
fn expand(mut declared: Vec<String>, count: usize) -> Option<(Vec<String>, Form)> {
    let collection = declared.pop()?;
    let (element, kind) = params_collection(&collection)?;
    let fixed = declared.len();
    declared.extend(std::iter::repeat_n(element.clone(), count));
    Some((declared, Form::Expanded { fixed, element, collection, kind }))
}

impl Bound<'_> {
    /// How argument `i` reaches its parameter: [`conversion`], and for [`Form::Converted`]'s
    /// last argument the implicit conversion that form stands for.
    fn conversion(&self, i: usize, arg: &Arg) -> Option<Conversion> {
        if matches!(self.form, Form::Converted(_)) && i + 1 == self.params.len() {
            return Some(Conversion::Implicit);
        }
        conversion(arg, self.params.get(i)?, *self.param_delegate_arity.get(i)?)
    }

    /// §12.6.4.2: every argument converts implicitly to its parameter.
    fn applicable(&self, args: &[Arg]) -> bool {
        self.params.len() == args.len() && args.iter().enumerate().all(|(i, a)| self.conversion(i, a).is_some())
    }

    fn expanded(&self) -> bool {
        matches!(self.form, Form::Expanded { .. })
    }

    /// The parameter list as the method declares it, for a message: an expanded form is
    /// spelt `params int[]`, not as the `int, int, int` this call expands it to.
    fn signature(&self) -> String {
        match &self.form {
            Form::Expanded { fixed, collection, .. } => {
                let mut shown: Vec<String> = self.params[..*fixed].to_vec();
                shown.push(format!("params {collection}"));
                shown.join(", ")
            }
            _ => self.params.join(", "),
        }
    }
}

/// One evaluated argument, with everything overload resolution needs to ask about it.
struct Arg {
    /// The C# name of its type: `int`, `string`, `int[]`, `VSCodeTestEvaluate.MyClass`.
    type_name: String,
    /// Its type and every base type, so a parameter declared at a base type is applicable.
    assignable_to: Vec<String>,
    /// Its live type, for inferring a method type argument from it. `None` for `null`
    /// and for anything with no type of its own, from which C# cannot infer either.
    ty: Option<ComPtr<ICorDebugType>>,
    value: Carried,
    /// Whether the argument was written as a constant, which §10.2.11 makes the difference
    /// between `Calc(1)` reaching a `byte` parameter and not.
    constant: bool,
    /// The type its expression is *declared* as, where a `params` call asked ([`Declared`]).
    declared: Declared,
}

/// The declared (static) type of an argument's expression, for the one decision this binder
/// does not leave to the value's own type: **whether a `params` method is handed its
/// collection or one element of it** (2026-11-13). Overload resolution here reads a live
/// argument by the type of the value it holds -- the recorded leniency that answers where C#
/// asks for a cast -- and for every other parameter that picks, at worst, an overload C# would
/// have needed the cast for. For a `params object[]` it would pick another *call*:
/// `Objects(boxed)` with `object boxed = words` is one element to C#, and by the value's type
/// (`string[]`, an `object[]` by covariance) it would be the array itself.
#[derive(Clone)]
enum Declared {
    /// Not asked: the value's own type stands.
    Unasked,
    /// Asked, and nothing types the expression statically.
    Unknown,
    /// Its static type, and what that converts to.
    As { type_name: String, assignable_to: Vec<String> },
}

/// `kept` is [`run_call`]'s: the chain walk's slot for an interpretation kept across links.
#[allow(clippy::too_many_arguments)]
fn call_on_type<'a>(
    ty: &ComPtr<ICorDebugType>,
    receiver: Receiver,
    name: &str,
    type_arg_exprs: &[TypeRef],
    arg_exprs: &[Expr],
    quoted: &str,
    source: &str,
    frame: &'a FrameInfo,
    modules: &'a Modules,
    kept: Option<&mut Option<Kept<'a>>>,
) -> Result<Carried> {
    let lead = format!("'{quoted}' is not evaluated: ");

    let mut candidates = candidates_on_type(ty, name, modules);
    // An extension method is looked for only when the type itself has nothing under the
    // name, which is C#'s order too (§12.8.10.3), and only for a written receiver: a bare
    // `WordCount()` inside a method has no first argument to hand it.
    let mut extension_receiver = None;
    // Where `candidates` are extension methods, the slices C# searches one at a time.
    let mut extension_sets: Vec<std::ops::Range<usize>> = Vec::new();
    if candidates.is_empty() {
        if let Some(receiver_arg) = extension_receiver_arg(&receiver, frame, modules)? {
            let in_scope = extension_candidates(name, frame, modules);
            if !in_scope.is_empty() {
                extension_receiver = Some(receiver_arg);
                extension_sets = in_scope.sets;
                candidates = in_scope.all;
            }
        }
    }
    if candidates.is_empty() {
        // **The name the message uses comes from the receiver where there is one.** A
        // value's `ICorDebugType` carries its arguments, so `List<int>` is spelt in full
        // rather than as the open `System.Collections.Generic.List`.
        let declaring = match &receiver {
            Receiver::Instance(v) | Receiver::Implicit(Some(v)) => values::describe(v, modules, Some(&frame.frame))
                .map(|d| d.type_name)
                .unwrap_or_else(|_| type_display_name(ty, modules)),
            Receiver::Copy(copy) => copy.type_name.clone(),
            Receiver::Built { type_name, .. } => type_name.clone(),
            Receiver::Computed(value) => value.ty().name().to_string(),
            _ => type_display_name(ty, modules),
        };
        // C#'s own CS1061, extension-method clause included: the scan above found no
        // `[Extension]` method of this name in any loaded module, so the clause is now a
        // measured statement rather than a promise.
        return Err(Error::Message(match receiver {
            Receiver::None => format!("'{declaring}' does not contain a definition for '{name}'"),
            _ => format!(
                "'{declaring}' does not contain a definition for '{name}' and no accessible extension method '{name}' accepting a first argument of type '{declaring}' could be found"
            ),
        }));
    }

    // The type arguments the user wrote, before the arguments: `test2<bool>(false)` is
    // wrong about `bool` before it is wrong about anything else.
    let mut explicit: Vec<(String, ComPtr<ICorDebugType>)> = Vec::with_capacity(type_arg_exprs.len());
    for written in type_arg_exprs {
        let built = instantiate::type_from_ast(written, frame, modules)?;
        let spelt = types::type_name(&built, modules)?;
        explicit.push((spelt, built));
    }

    // The arguments next, because applicability is a question about them and because an
    // argument that cannot be evaluated is a better thing to report than an overload set.
    let looked_for_extensions = extension_receiver.is_some();
    let mut args = Vec::with_capacity(arg_exprs.len() + 1);
    if let Some(receiver_arg) = extension_receiver {
        args.push(receiver_arg);
    }
    for expr in arg_exprs {
        args.push(argument(expr, source, frame, modules).map_err(|e| match e {
            Error::Unsupported(m) if m.is_empty() => Error::Unsupported(format!(
                "{lead}its argument '{}' is not evaluated",
                expr.span.slice(source).unwrap_or_default()
            )),
            other => other,
        })?);
    }
    // A `params` candidate these arguments could be the expanded form of: whether the last
    // one is the collection or an element is C#'s decision on its *declared* type.
    let ask_declared = |args: &mut Vec<Arg>, candidates: &[Candidate]| {
        let (Some(expr), Some(last)) = (arg_exprs.last(), args.last_mut()) else { return };
        if matches!(last.value, Carried::Live(_))
            && matches!(last.declared, Declared::Unasked)
            && candidates.iter().any(|c| takes_params(c, arg_exprs.len() + usize::from(c.extension), modules))
        {
            last.declared = match static_argument(expr, source, frame, modules) {
                Some(typed) => Declared::As { type_name: typed.type_name, assignable_to: typed.assignable_to },
                None => Declared::Unknown,
            };
        }
    };
    ask_declared(&mut args, &candidates);

    // **No applicable method of the type's own, then its extension methods** (C# §12.8.10.3:
    // "if the normal processing of the invocation finds no applicable methods, an attempt is
    // made to process the construct as an extension method invocation"). The type having a
    // method of the name is not the same as one applying: `OrderedIterator<T>` declares a
    // private `Last(T[])`, and `nums.OrderBy(n => n).Last()` is `Enumerable.Last`. Until
    // 2026-10-24 any method of the name hid every extension, and that answered "No overload
    // for method 'Last' takes 0 arguments". Where no extension applies either, the type's
    // own refusal is the one reported, as C# reports it.
    let extensions: ExtensionGroups;
    let first_pass = if extension_sets.is_empty() {
        resolve_overload(&candidates, &explicit, &args, name, &lead, modules)
    } else {
        resolve_in_sets(&candidates, &extension_sets, &explicit, &args, name, &lead, modules)
    };
    let chosen = match first_pass {
        Ok(bound) => bound,
        Err(Error::Message(own)) if !looked_for_extensions && !own.contains("is ambiguous") => {
            let Some(receiver_arg) = extension_receiver_arg(&receiver, frame, modules)? else { return Err(Error::Message(own)) };
            extensions = extension_candidates(name, frame, modules);
            if extensions.is_empty() {
                return Err(Error::Message(own));
            }
            args.insert(0, receiver_arg);
            ask_declared(&mut args, &extensions.all);
            match extensions.resolve(&explicit, &args, name, &lead, modules) {
                Ok(bound) => bound,
                Err(_) => return Err(Error::Message(own)),
            }
        }
        Err(e) => return Err(e),
    };
    // **A static method is not reachable through an instance** (CS0176), and `this.Calc1()`
    // in the corpus is exactly that: `Calc1` is static on `test_this_t`, netcoredbg refuses
    // it, and the first version of this binder answered 15. The distinction the check needs
    // is not "is there a receiver" but "did the user write one": a bare `Calc1()` inside an
    // instance method has `this` to hand and is still a static call. An extension method
    // is static *and* written through an instance, and that is its whole point.
    match (chosen.candidate.is_static, chosen.candidate.extension, &receiver) {
        (true, false, Receiver::Instance(_) | Receiver::Copy(_) | Receiver::Built { .. } | Receiver::Computed(_)) => {
            return Err(Error::Message(format!(
                "Member '{}.{name}()' cannot be accessed with an instance reference; qualify it with a type name instead",
                chosen.candidate.declaring
            )))
        }
        (false, _, Receiver::None | Receiver::Implicit(None)) => {
            return Err(Error::Message(format!(
                // C#'s CS0120 verbatim, parentheses included: the member is a method and
                // the compiler's own message says so by spelling it as a call.
                "An object reference is required for the non-static field, method, or property '{}.{name}()'",
                chosen.candidate.declaring
            )))
        }
        _ => {}
    }

    let receiver = if chosen.candidate.extension { CallThis::None } else { receiver.into_this() };
    run_call(&chosen, receiver, args, &lead, source, frame, modules, kept)
}

/// A written receiver as the first argument of an extension method: a live value, a struct
/// copy, or an object the previous link built (`nums.Where(...).Sum()`: the iterator is
/// `Sum`'s first argument, typed as the object it is -- its class, its bases, their
/// interfaces). `None` for a receiver the user did not write.
fn extension_receiver_arg(receiver: &Receiver, frame: &FrameInfo, modules: &Modules) -> Result<Option<Arg>> {
    Ok(match receiver {
        Receiver::Instance(value) => Some(argument_of_value(value.clone(), false, frame, modules)?),
        Receiver::Copy(copy) => Some(copy_arg(copy.clone(), modules)),
        Receiver::Built { value, ty, type_name } => Some(Arg {
            type_name: type_name.clone(),
            assignable_to: base_type_names_of_type(ty, modules),
            ty: Some(ty.clone()),
            value: Carried::Built { value: value.clone(), ty: ty.clone(), type_name: type_name.clone(), lead: String::new() },
            constant: false,
            declared: Declared::Unasked,
        }),
        Receiver::Computed(value) => Some(computed_argument(value.clone(), false, modules)),
        Receiver::Implicit(_) | Receiver::None => None,
    })
}

/// `receiver[a, b]` where the receiver does not index by position: C#'s *indexer*, which
/// is a property that takes arguments and in IL is a call to its getter. M4 is M2's getter
/// interpretation with M3's argument binding, and this is the line where the two meet.
fn indexer_call<'a>(
    receiver: CallThis,
    args: Vec<Arg>,
    quoted: &str,
    source: &str,
    frame: &'a FrameInfo,
    modules: &'a Modules,
    built: Option<(&ComPtr<ICorDebugType>, &str, &mut Option<Kept<'a>>)>,
) -> Result<Carried> {
    let (built_ty, built_name, kept) = match built {
        Some((ty, name, kept)) => (Some(ty.clone()), Some(name.to_string()), Some(kept)),
        None => (None, None, None),
    };
    let ty = match &receiver {
        CallThis::Live(value) => {
            if values::is_null_reference(value) {
                return Err(Error::null_reference());
            }
            values::peel(value)?.ty
        }
        CallThis::Copy(copy) => copy.ty.clone(),
        CallThis::Built(_) => built_ty.clone().ok_or_else(|| Error::State("a built receiver with no type".into()))?,
        CallThis::None | CallThis::Computed(_) => return Err(Error::State("an indexer read with no receiver".into())),
    };
    let name = indexer_getter(&ty, modules);
    let lead = format!("'{quoted}' is not evaluated: ");
    let candidates = candidates_on_type(&ty, &name, modules);
    if candidates.is_empty() {
        // C#'s CS0021, and the receiver is named the way it is everywhere else here: from
        // the value, so a generic type is spelt with its arguments.
        let declaring = match &receiver {
            CallThis::Live(value) => values::describe(value, modules, Some(&frame.frame)).map(|d| d.type_name).unwrap_or_else(|_| type_display_name(&ty, modules)),
            CallThis::Copy(copy) => copy.type_name.clone(),
            CallThis::Built(_) => built_name.clone().unwrap_or_else(|| type_display_name(&ty, modules)),
            CallThis::None | CallThis::Computed(_) => type_display_name(&ty, modules),
        };
        return Err(Error::Message(format!(
            "Cannot apply indexing with [] to an expression of type '{declaring}'"
        )));
    }
    let chosen = resolve_overload(&candidates, &[], &args, &name, &lead, modules)?;
    run_call(&chosen, receiver, args, &lead, source, frame, modules, kept)
}

/// `receiver[1, 2]` with every index an integer literal -- Phase 1's shape -- on a receiver
/// that does not index by position. Phase 1 reaches the indexer through this and nothing
/// else, so `simpleInt[0]` is answered without every `array[0]` in the corpus changing path.
pub(super) fn index_by_positions(
    value: &ComPtr<ICorDebugValue>,
    indices: &[u32],
    quoted: &str,
    frame: &FrameInfo,
    modules: &Modules,
) -> Result<ComPtr<ICorDebugValue>> {
    let args = indices
        .iter()
        .map(|i| computed_argument(CsValue::Int(*i as i32), true, modules))
        .collect();
    carried_result(indexer_call(CallThis::Live(value.clone()), args, quoted, quoted, frame, modules, None)?)
}

/// The name of a type's indexer getter: `get_Item`, unless `[DefaultMember]` renames it,
/// which is how `System.String` spells `get_Chars`. The attribute sits on the type that
/// declares the indexer, so the walk is the same one the candidates take.
fn indexer_getter(ty: &ComPtr<ICorDebugType>, modules: &Modules) -> String {
    const DEFAULT_MEMBER: &str = "System.Reflection.DefaultMemberAttribute";
    let mut current = Some(ty.clone());
    while let Some(t) = current {
        if let Ok(class) = com_get!(t, GetClass => ICorDebugClass) {
            if let Ok((module, td)) = modules.for_class(&class) {
                if let Some(name) = module
                    .metadata
                    .custom_attribute(td, DEFAULT_MEMBER)
                    .as_deref()
                    .and_then(attribute_string)
                {
                    return format!("get_{name}");
                }
            }
        }
        current = com_get!(t, GetBase => ICorDebugType).ok();
    }
    "get_Item".to_string()
}

/// The single string constructor argument of a custom attribute blob (II.23.3): the
/// prolog, then a `SerString`.
fn attribute_string(blob: &[u8]) -> Option<String> {
    if blob.len() < 3 || u16::from_le_bytes([blob[0], blob[1]]) != 0x0001 {
        return None;
    }
    // 0xFF is the null string, which is not a name.
    if blob[2] == 0xFF {
        return None;
    }
    let mut pos = 2usize;
    let len = types::compressed_at(blob, &mut pos)? as usize;
    String::from_utf8(blob.get(pos..pos.checked_add(len)?)?.to_vec()).ok()
}

/// `receiver[key]` answered out of a keyed collection view (`values::view_lookup`), or
/// `None` -- the indexer's to answer -- for any other argument list or receiver.
fn view_lookup(value: &ComPtr<ICorDebugValue>, args: &[Arg], frame: &FrameInfo, modules: &Modules) -> Result<Option<ComPtr<ICorDebugValue>>> {
    let [arg] = args else { return Ok(None) };
    let key = match &arg.value {
        Carried::Computed(v) => Some(v.clone()),
        Carried::Live(v) => super::primitive_of(v, modules, frame),
        _ => None,
    };
    match key.and_then(|key| super::view_key(key, arg.constant)) {
        Some(key) => values::view_lookup(value, &key, modules),
        None => Ok(None),
    }
}

/// Every argument read as an integer, or `None` if any is not one -- indices a receiver
/// could use by position. A `char` is one: C# converts it implicitly, and `a['']` is
/// an index rather than a type error.
fn positions(args: &[Arg], frame: &FrameInfo, modules: &Modules) -> Option<Vec<i64>> {
    let mut out = Vec::with_capacity(args.len());
    for arg in args {
        let value = match &arg.value {
            Carried::Computed(v) => v.clone(),
            Carried::Live(v) => super::primitive_of(v, modules, frame)?,
            Carried::Void | Carried::Lambda(_) | Carried::Copy(_) | Carried::Typed { .. } | Carried::Built { .. } => return None,
        };
        out.push(match value {
            CsValue::SByte(v) => i64::from(v),
            CsValue::Byte(v) => i64::from(v),
            CsValue::Short(v) => i64::from(v),
            CsValue::UShort(v) => i64::from(v),
            CsValue::Char(v) => i64::from(v),
            CsValue::Int(v) => i64::from(v),
            CsValue::UInt(v) => i64::from(v),
            CsValue::Long(v) => v,
            CsValue::ULong(v) => i64::try_from(v).ok()?,
            _ => return None,
        });
    }
    Some(out)
}

/// Every method of this type or a base of it under `name`.
///
/// The walk is over `ICorDebugType`s rather than classes, most-derived first, because a
/// type carries the arguments its class does not: `TestGeneric<int, string>`'s `test1(T)`
/// and `test1(U)` are `test1(int)` and `test1(string)` only once the arguments are in
/// hand, and `GetBase` hands back each base already instantiated, which is also what
/// carries the walk through a `TypeSpec` base and into another assembly. A signature
/// already seen is not collected again, so an `override` hides the declaration it
/// overrides and C#'s `new` hides the method it shadows — both of which would otherwise
/// show up as a spurious ambiguity between two identical parameter lists.
fn candidates_on_type(ty: &ComPtr<ICorDebugType>, name: &str, modules: &Modules) -> Vec<Candidate> {
    let mut out: Vec<Candidate> = Vec::new();
    // **An array's members are `System.Array`'s** (C# §17.2.2: every array type derives from
    // it). An array type has no class of its own -- `GetClass` does not answer for an
    // `SZARRAY` -- so the walk below ended before it started and `numbers.GetEnumerator()`
    // was "'int[]' does not contain a definition" (2026-10-25). The walk starts at
    // `System.Array` instead, which reaches `Object` through it; `this` is still the array.
    let mut current = Some(if super::memory::is_array(ty) { class_type(ty, modules).unwrap_or_else(|_| ty.clone()) } else { ty.clone() });
    while let Some(t) = current {
        let Some(declared) = declared_on(&t, name, modules) else { break };
        for candidate in declared {
            if out.iter().any(|c| c.shape == candidate.shape && c.method_arity == candidate.method_arity) {
                continue;
            }
            out.push(candidate);
        }
        current = com_get!(t, GetBase => ICorDebugType).ok();
    }
    out
}

/// The methods named `name` that one level of a hierarchy declares itself, as candidates
/// under that level's type arguments. `None` where the type has no class to read (a
/// primitive, or a type in a module not loaded), which ends a walk up the hierarchy.
fn declared_on(t: &ComPtr<ICorDebugType>, name: &str, modules: &Modules) -> Option<Vec<Candidate>> {
    let class = com_get!(t, GetClass => ICorDebugClass).ok()?;
    let (module, td) = modules.for_class(&class).ok()?;
    let module_idx = modules.iter().find(|(_, m)| std::ptr::eq(*m, module)).map(|(i, _)| i)?;
    let class_args = types::type_parameters(t).unwrap_or_default();
    let class_names: Vec<String> = class_args
        .iter()
        .map(|a| types::type_name(a, modules).unwrap_or_else(|_| "?".to_string()))
        .collect();
    let full = module.metadata.type_def_full_name(td).unwrap_or_default();
    // A non-generic type keeps its metadata spelling in messages, which is what the
    // corpus recorded at M3a; a generic one is spelt with its arguments, because
    // `TestGeneric`2` is the right name in a token table and the wrong one in a watch
    // window.
    let declaring = if class_args.is_empty() { full } else { types::type_name(t, modules).unwrap_or(full) };
    let mut out = Vec::new();
    for md in module.metadata.enum_methods(td).unwrap_or_default() {
        let Ok(props) = module.metadata.method_props(md) else { continue };
        if props.name != name {
            continue;
        }
        let arity = types::method_generic_arity(&props.signature);
        let placeholders = method_placeholders(arity);
        let shape = types::method_param_types(&module.metadata, &props.signature, &class_names, &placeholders);
        out.push(Candidate {
            module_idx,
            token: md,
            is_static: props.attrs & MD_STATIC != 0,
            special_name: props.attrs & mdSpecialName != 0,
            signature: props.signature,
            shape,
            declaring: declaring.clone(),
            class_args: class_args.clone(),
            class_names: class_names.clone(),
            method_arity: arity,
            extension: false,
        });
    }
    Some(out)
}

/// The `!!0`, `!!1`… a method's own type parameters render as before they are known.
/// Not `M0`: a user could name a type that, and a placeholder has to be something no C#
/// type can be spelt as.
fn method_placeholders(arity: usize) -> Vec<String> {
    (0..arity).map(|i| format!("!!{i}")).collect()
}

/// Every `[Extension]` method named `name` in scope at the frame, the user's own modules
/// first within each scope so a redefinition wins the way a redefined type does in
/// `Modules::find_type`.
///
/// **Only the namespaces in scope** (C# §12.8.10.3; decided by the user 2026-11-01, "yes,
/// like C#"): a candidate's class must be in the frame's namespace or one enclosing it, or
/// in a namespace a `using`/`global using` in force at the frame imports, or be a type a
/// `using static` names -- the PDB's import scopes, which `type_prefix` already reads. A
/// file that does not import `System.Linq` has no LINQ in the debugger, as in C#. Until
/// 2026-11-02 every loaded module was in scope, which found methods the source could not
/// name. [`extension_scopes`] has the order the sets are searched in.
///
/// Every extension method of this name the frame's code can call: C# §12.8.10.3 considers
/// only *accessible* ones. An `internal` extension class in another assembly is invisible to
/// the program's own code, and the framework is full of them -- System.Reflection.Metadata's
/// `EnumerableExtensions.Select` has LINQ's exact signature, and EF Core ships three copies of
/// an `Any(IEnumerable)` -- so without this `headers.Select(h => h.Key)` was "ambiguous"
/// between LINQ and a method no C# file in the program could call (found on Jellyfin,
/// 2026-11-01). An assembly that grants the frame's `InternalsVisibleTo` keeps its internal
/// ones. With no frame module to ask from, nothing is filtered, as before.
fn extension_candidates(name: &str, frame: &FrameInfo, modules: &Modules) -> ExtensionGroups {
    let scopes = extension_scopes(frame, modules);
    let mut found: Vec<(usize, Candidate)> = Vec::new();
    let caller = frame.module.and_then(|i| modules.get(i).map(|m| (i, m)));
    let caller_assembly = caller.and_then(|(_, m)| m.metadata.scope_name().ok()).map(|n| assembly_simple_name(&n).to_string());
    let ordered = modules.iter().filter(|(_, m)| m.is_user_code()).chain(modules.iter().filter(|(_, m)| !m.is_user_code()));
    for (module_idx, module) in ordered {
        let own = caller.is_none_or(|(i, _)| i == module_idx);
        // Asked once a module, and only where a non-public extension turns up.
        let mut friend: Option<bool> = None;
        let mut sees_internals = || {
            *friend.get_or_insert_with(|| caller_assembly.as_deref().is_some_and(|caller| grants_internals_to(module, caller)))
        };
        // Each class's verdict once, however many overloads it declares.
        let mut class_of: Option<(u32, Option<(usize, String)>)> = None;
        for (td, md) in module.extension_methods(name) {
            if class_of.as_ref().is_none_or(|(t, _)| *t != td) {
                let declaring = module.metadata.type_def_full_name(td).unwrap_or_default();
                // An extension class is top level (CS1109), so everything before its last dot
                // is its namespace. Not in scope at the frame: not a candidate (C#'s rule,
                // below).
                let namespace = declaring.rsplit_once('.').map_or("", |(ns, _)| ns);
                let in_scope = scopes.iter().position(|s| s.contains(namespace, module_idx, td));
                // An extension class is top level (CS1109), so its visibility is public or not.
                let visible = in_scope.is_some() && {
                    let public_class = module.metadata.type_def_props(td).is_ok_and(|p| p.flags & TD_VISIBILITY_MASK == TD_PUBLIC);
                    own || public_class || sees_internals()
                };
                class_of = Some((td, in_scope.filter(|_| visible).map(|g| (g, declaring))));
            }
            let Some((_, Some((group, declaring)))) = &class_of else { continue };
            let group = *group;
            let Ok(props) = module.metadata.method_props(md) else { continue };
            let access = props.attrs & MD_MEMBER_ACCESS_MASK;
            let reachable = match access {
                MD_PUBLIC => true,
                MD_ASSEM | MD_FAM_OR_ASSEM => own || sees_internals(),
                // Private, protected, private protected: never from outside the class.
                _ => false,
            };
            if !reachable {
                continue;
            }
            let arity = types::method_generic_arity(&props.signature);
            let shape = types::method_param_types(&module.metadata, &props.signature, &[], &method_placeholders(arity));
            found.push((group, Candidate {
                module_idx,
                token: md,
                is_static: true,
                special_name: props.attrs & mdSpecialName != 0,
                signature: props.signature,
                shape,
                declaring: declaring.clone(),
                class_args: Vec::new(),
                class_names: Vec::new(),
                method_arity: arity,
                extension: true,
            }));
        }
    }
    // Stable, so the user's modules stay first within a set.
    found.sort_by_key(|(group, _)| *group);
    let mut sets: Vec<std::ops::Range<usize>> = Vec::new();
    for (i, (group, _)) in found.iter().enumerate() {
        match sets.last_mut() {
            Some(last) if found[last.start].0 == *group => last.end = i + 1,
            _ => sets.push(i..i + 1),
        }
    }
    ExtensionGroups { all: found.into_iter().map(|(_, c)| c).collect(), sets }
}

/// The extension methods in scope at a frame, one candidate set per step of C#'s search
/// (§12.8.10.3), innermost first. C# tries the sets in order and takes the first in which a
/// method applies: an extension in the frame's own namespace hides an imported one of the
/// same shape rather than being ambiguous with it, and an ambiguity is an error only within
/// one set.
struct ExtensionGroups {
    /// Every candidate, set by set.
    all: Vec<Candidate>,
    /// Each non-empty set's slice of `all`, innermost first.
    sets: Vec<std::ops::Range<usize>>,
}

impl ExtensionGroups {
    fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    fn resolve<'a>(
        &'a self,
        explicit: &[(String, ComPtr<ICorDebugType>)],
        args: &[Arg],
        name: &str,
        lead: &str,
        modules: &Modules,
    ) -> Result<Bound<'a>> {
        resolve_in_sets(&self.all, &self.sets, explicit, args, name, lead, modules)
    }
}

/// Overload resolution set by set over extension candidates: the first set with an applicable
/// method answers, and an ambiguity within a set is the answer too. Where no set has one, the
/// refusal is the one resolution over every candidate gives, which names the closest miss.
fn resolve_in_sets<'a>(
    all: &'a [Candidate],
    sets: &[std::ops::Range<usize>],
    explicit: &[(String, ComPtr<ICorDebugType>)],
    args: &[Arg],
    name: &str,
    lead: &str,
    modules: &Modules,
) -> Result<Bound<'a>> {
    if sets.len() <= 1 {
        return resolve_overload(all, explicit, args, name, lead, modules);
    }
    let mut last = None;
    for set in sets {
        match resolve_overload(&all[set.clone()], explicit, args, name, lead, modules) {
            Ok(bound) => return Ok(bound),
            Err(Error::Message(m)) if m.contains("is ambiguous") => return Err(Error::Message(m)),
            Err(e) => last = Some(e),
        }
    }
    // Every set refused: one resolution over them all says why in the words it always has
    // (the first candidate's reason, the overload set named whole). It cannot find an
    // applicable method no set had.
    match resolve_overload(all, explicit, args, name, lead, modules) {
        Ok(_) => Err(last.expect("at least two sets")),
        Err(e) => Err(e),
    }
}

/// One step of C#'s extension-method search: a namespace whose own classes are searched,
/// or the `using` directives of one import scope -- the namespaces they import and the
/// types `using static` names (whose extension methods count; their other members are
/// `static_imports`'). An alias (`using L = System.Linq;`) brings in no extension methods.
enum ExtensionScope {
    Namespace(String),
    Imports { namespaces: Vec<String>, types: Vec<(usize, u32)> },
}

impl ExtensionScope {
    fn contains(&self, namespace: &str, module_idx: usize, td: u32) -> bool {
        match self {
            ExtensionScope::Namespace(ns) => ns == namespace,
            ExtensionScope::Imports { namespaces, types } => {
                namespaces.iter().any(|ns| ns == namespace) || types.contains(&(module_idx, td))
            }
        }
    }
}

/// C#'s search order for extension methods at a frame (§12.8.10.3), as Roslyn's expression
/// evaluator builds it (`CompilationContext.CreateBinderChain`, dotnet/roslyn, MIT, read
/// 2026-11-02): the frame's namespace, then its import scope's `using`s, then the enclosing
/// namespace and the next import scope, out to the global namespace -- one import scope per
/// namespace level, innermost first. Scopes left over past the global namespace (the
/// project's `global using`s, which Roslyn's portable PDB puts in a parent of the file's
/// scope) are searched after it, in order: Roslyn's evaluator reads them as import groups
/// too. With no PDB, or for a `[DebuggerDisplay]` fragment's type scope (which has no
/// `using` in force: `frames::TypeScope`), the namespaces alone, as Roslyn binds a frame
/// without import records.
fn extension_scopes(frame: &FrameInfo, modules: &Modules) -> Vec<ExtensionScope> {
    let namespaces = super::frame_namespaces(frame, modules);
    let mut imports: Vec<ExtensionScope> = Vec::new();
    if frame.scope.is_none() {
        if let Some(module) = frame.module.and_then(|i| modules.get(i)) {
            if let Some(pdb) = &module.pdb {
                for scope in pdb.imports(frame.method_token) {
                    let mut namespaces = Vec::new();
                    let mut types = Vec::new();
                    for import in scope {
                        match import {
                            ppdb::Import::Namespace(ns) | ppdb::Import::AssemblyNamespace { namespace: ns, .. } => namespaces.push(ns.clone()),
                            ppdb::Import::Type(coded) => {
                                if let Some(hit) = super::imported_type(*coded, frame, module, modules) {
                                    types.push(hit);
                                }
                            }
                            _ => {}
                        }
                    }
                    imports.push(ExtensionScope::Imports { namespaces, types });
                }
            }
        }
    }
    let mut out = Vec::with_capacity(namespaces.len() + imports.len());
    let mut imports = imports.into_iter();
    for ns in namespaces {
        out.push(ExtensionScope::Namespace(ns));
        if let Some(scope) = imports.next() {
            out.push(scope);
        }
    }
    out.extend(imports);
    out
}

const TD_VISIBILITY_MASK: u32 = 0x7;
const TD_PUBLIC: u32 = 0x1;
const MD_MEMBER_ACCESS_MASK: u32 = 0x7;
const MD_ASSEM: u32 = 0x3;
const MD_FAM_OR_ASSEM: u32 = 0x5;
const MD_PUBLIC: u32 = 0x6;
const INTERNALS_VISIBLE_TO: &str = "System.Runtime.CompilerServices.InternalsVisibleToAttribute";

/// `Jellyfin.Api` for a scope named `Jellyfin.Api.dll`: the name an `InternalsVisibleTo`
/// grants to.
fn assembly_simple_name(scope: &str) -> &str {
    let file = scope.rsplit(['/', '\\']).next().unwrap_or(scope);
    file.strip_suffix(".dll").or_else(|| file.strip_suffix(".exe")).unwrap_or(file)
}

/// Whether `module`'s assembly names `caller` in an `[InternalsVisibleTo]`. The attribute's one
/// argument is `"Name"` or `"Name, PublicKey=..."` (ECMA-335 II.23.3: prolog, then a packed
/// length and UTF-8); the name is compared case-insensitively, as assembly names are, and the
/// key is not checked -- the compiler already refused a friend whose key did not match.
fn grants_internals_to(module: &crate::module::Module, caller: &str) -> bool {
    const ASSEMBLY_TOKEN: u32 = 0x2000_0001;
    module.metadata.custom_attributes(ASSEMBLY_TOKEN, INTERNALS_VISIBLE_TO).iter().any(|blob| {
        let Some(rest) = blob.strip_prefix(&[0x01, 0x00]) else { return false };
        let Some((&len, text)) = rest.split_first() else { return false };
        // A one-byte packed length covers any assembly name under 128 bytes; a longer
        // argument (a full public key) uses two, and its name still comes first.
        let (len, text) = if len & 0x80 == 0 {
            (len as usize, text)
        } else {
            let Some((&low, text)) = text.split_first() else { return false };
            ((((len & 0x3f) as usize) << 8) | low as usize, text)
        };
        let Some(granted) = text.get(..len).and_then(|t| std::str::from_utf8(t).ok()) else { return false };
        granted.split(',').next().is_some_and(|n| n.trim().eq_ignore_ascii_case(caller))
    })
}

/// Settle a candidate's method type arguments, or say why it cannot be called with these.
///
/// Three cases, in C#'s order. A non-generic method takes no type arguments (CS0308). A
/// generic one takes exactly as many as it declares (CS0305). And with none written,
/// inference — the narrow kind this file's header describes: a parameter that *is* a
/// method type parameter binds it to the argument's type; a parameter that merely
/// contains one (`IEnumerable<T>`) is not walked, so `lists.ElementAt(0)` refuses with
/// CS0411 rather than guessing `string` from a `List<string>` it has not looked inside.
fn bind<'a>(
    candidate: &'a Candidate,
    explicit: &[(String, ComPtr<ICorDebugType>)],
    args: &[Arg],
    name: &str,
    expanded: Option<usize>,
    modules: &Modules,
) -> std::result::Result<Bound<'a>, String> {
    let module = modules.get(candidate.module_idx).ok_or_else(|| "module went away".to_string())?;
    // The expanded form of a `params` parameter (§12.6.4.2) for `count` gathered arguments:
    // the declared list with its last parameter replaced by that many of its element type,
    // which is also the list type inference reads (§12.6.3.2 infers from each gathered
    // argument against the element type).
    let formed = |declared: Vec<String>| match expanded {
        None => Ok((declared, Form::Normal)),
        Some(count) => expand(declared, count).ok_or_else(|| format!("'{}.{name}' has no 'params' parameter this gathers", candidate.declaring)),
    };
    if candidate.method_arity == 0 {
        if !explicit.is_empty() {
            return Err(format!(
                "The non-generic method '{}.{name}' cannot be used with type arguments",
                candidate.declaring
            ));
        }
        let (params, form) = formed(candidate.shape.clone())?;
        let param_delegate_arity = params.iter().map(|p| delegate_arity(p, modules)).collect();
        return Ok(Bound { candidate, params, method_args: Vec::new(), method_names: Vec::new(), param_delegate_arity, form });
    }
    let (shape, _) = formed(candidate.shape.clone())?;
    let (method_names, method_args): (Vec<String>, Vec<ComPtr<ICorDebugType>>) = if !explicit.is_empty() {
        if explicit.len() != candidate.method_arity {
            return Err(format!(
                "Using the generic method '{}.{name}' requires {} type arguments",
                candidate.declaring, candidate.method_arity
            ));
        }
        explicit.iter().cloned().unzip()
    } else {
        let cannot = || {
            format!(
                "The type arguments for method '{}.{name}' cannot be inferred from the usage. Try specifying the type arguments explicitly.",
                candidate.declaring
            )
        };
        if shape.len() != args.len() {
            return Err(cannot());
        }
        let mut inferred: Vec<Option<(String, ComPtr<ICorDebugType>)>> = vec![None; candidate.method_arity];
        // The arguments standing where each type parameter itself is declared: its lower
        // bounds (§12.6.3.9).
        let mut lower: Vec<Vec<&Arg>> = vec![Vec::new(); candidate.method_arity];
        for (param, arg) in shape.iter().zip(args) {
            // The parameter *is* the type parameter: `test2(!!0)`. The argument's own type
            // is the answer, and its live type comes with it. **Several arguments of
            // different types are several lower bounds, fixed as §12.6.3.12 fixes them**: the
            // one bound every other converts to implicitly (`Len(vi, vl)` for `Len<T>(params
            // T[])` is `Len<long>`; until 2026-11-13 any second type was CS0411, which C# says
            // only where no bound takes the rest -- `Len(1, "a")`).
            if let Some(index) = param.strip_prefix("!!").and_then(|n| n.parse::<usize>().ok()) {
                if arg.ty.is_none() {
                    return Err(cannot());
                }
                if let (true, Some((seen, _))) = (lower[index].is_empty(), &inferred[index]) {
                    if *seen != arg.type_name {
                        return Err(cannot());
                    }
                }
                lower[index].push(arg);
                let reaches = |from: &Arg, to: &Arg| {
                    from.type_name == to.type_name || implicit_between(&from.type_name, &to.type_name) || from.assignable_to.contains(&to.type_name)
                };
                let fixed = lower[index].iter().find(|c| lower[index].iter().all(|b| reaches(b, c)));
                inferred[index] = fixed.and_then(|c| Some((c.type_name.clone(), c.ty.clone()?)));
                continue;
            }
            if !param.contains("!!") {
                continue;
            }
            // The type parameter is *inside* a constructed type: `IEnumerable<!!0>`, which
            // is how every LINQ operator declares its source. C# §12.6.3 gathers bounds by
            // descending both types together; this does the same on the rendered names,
            // which is the vocabulary overload resolution already works in.
            //
            // **A failure here is not a failure.** Inference collects what it can from each
            // argument and only the unbound parameter at the end is an error -- which is
            // also what makes a lambda work: `Any(source, predicate)` learns `!!0` from the
            // source, and `Func<!!0, bool>` against a lambda contributes nothing because a
            // lambda has no type until its parameter types are fixed.
            for (index, spelt) in unify_type_argument(param, arg) {
                if inferred[index].is_some() {
                    continue;
                }
                let Some(ty) = inferred_type_of(&spelt, modules) else { continue };
                inferred[index] = Some((spelt, ty));
            }
        }
        // §12.6.3's second phase, output type inference: a lambda whose parameter types are
        // now all fixed is typed, and its body's type fixes what the delegate *returns* --
        // `Select<TSource, TResult>` learns `TSource` from the source above and `TResult`
        // only here. Repeated while it makes progress, because one lambda's result can fix
        // another's input.
        loop {
            let mut progress = false;
            for (param, arg) in shape.iter().zip(args) {
                let Carried::Lambda(lambda) = &arg.value else { continue };
                let Some((inputs, output)) = delegate_signature(param, modules) else { continue };
                if !output.contains("!!") || inputs.len() != lambda.parameters.len() {
                    continue;
                }
                let output_unfixed = unfixed(&output, &inferred);
                if output_unfixed.is_empty() {
                    continue;
                }
                let Some(typed) = lambda_parameters(&lambda.parameters, &inputs, |input| substitute(input, &inferred), modules) else { continue };
                let Some(body_ty) = lambda_result_type(&lambda.body, &typed, modules) else { continue };
                let mut bound = Vec::new();
                if !unify(&substitute(&output, &inferred), &body_ty, &mut bound) {
                    continue;
                }
                for (index, spelt) in bound {
                    if inferred[index].is_some() {
                        continue;
                    }
                    let Some(ty) = inferred_type_of(&spelt, modules) else { continue };
                    inferred[index] = Some((spelt, ty));
                    progress = true;
                }
            }
            if !progress {
                break;
            }
        }
        if inferred.iter().any(Option::is_none) {
            return Err(cannot());
        }
        inferred.into_iter().flatten().unzip()
    };
    let (params, form) = formed(types::method_param_types(&module.metadata, &candidate.signature, &candidate.class_names, &method_names))?;
    let param_delegate_arity = params.iter().map(|p| delegate_arity(p, modules)).collect();
    Ok(Bound { candidate, params, method_args, method_names, param_delegate_arity, form })
}

/// The live type an inferred type argument's rendered name denotes: [`named_type_of`], and a
/// `T?` as `System.Nullable<T>` over it. `maybes.Take(3)` on an `int?[]` unifies `!!0` with
/// `int?` from the array's `IEnumerable<int?>`, a name `named_type_of` has no type for, and
/// the whole inference was refused as CS0411 (found 2026-10-26 on corpus `Linq`; C# §12.6.3
/// infers `int?`).
///
/// **And a constructed name, built from its parts** (2026-11-01): every LINQ operator over a
/// dictionary infers `TSource` as `KeyValuePair<TKey, TValue>`, a name `named_type_of` has no
/// type for, so `small.Any()`, `.Where(kv => ..)`, `.First()` on any `Dictionary` were refused
/// as CS0411 -- found on Jellyfin as `Request.Headers.Any()`, where the refusal surfaced as an
/// ambiguity among the inapplicable rest. `Head<A, B>` is the generic `Head`2` over `A` and
/// `B`, each inferred the same way; `E[]` and `E[,]` are arrays of `E`. The type built is
/// rendered back and must spell `spelt` exactly: a name this cannot rebuild (a tuple, a type
/// nested in a generic one) is still not inferred, which is a refusal, never another type.
fn inferred_type_of(spelt: &str, modules: &Modules) -> Option<ComPtr<ICorDebugType>> {
    if let Some(inner) = spelt.strip_suffix('?') {
        let inner = inferred_type_of(inner, modules)?;
        let (_, module, td) = modules.find_type("System.Nullable`1")?;
        let class = com_get!(module.raw, GetClassFromToken => ICorDebugClass, td).ok()?;
        return instantiate::instantiate(&class, &[inner], modules).ok();
    }
    let built = if let Some((element, rank)) = split_array(spelt) {
        let element = inferred_type_of(element, modules)?;
        let (_, module) = modules.iter().next()?;
        let (et, rank) = if rank == 1 { (ELEMENT_TYPE_SZARRAY, 1) } else { (ELEMENT_TYPE_ARRAY, rank as u32) };
        instantiate::composite(module, et, rank, &element).ok()?
    } else if let Some((head, args)) = split_generic(spelt) {
        let args = args.iter().map(|a| inferred_type_of(a, modules)).collect::<Option<Vec<_>>>()?;
        let (_, module, td) = modules.find_type(&format!("{head}`{}", args.len()))?;
        let class = com_get!(module.raw, GetClassFromToken => ICorDebugClass, td).ok()?;
        instantiate::instantiate(&class, &args, modules).ok()?
    } else {
        return named_type_of(spelt, modules);
    };
    (types::type_name(&built, modules).ok()? == spelt).then_some(built)
}

/// [`inferred_type_of`], for `eval::memory`: the `Nullable<U>` a lambda's answer goes back as.
pub(super) fn inferred_type_public(spelt: &str, modules: &Modules) -> Option<ComPtr<ICorDebugType>> {
    inferred_type_of(spelt, modules)
}

/// The compiler's sentence when a lambda whose body C# types as the `T?` `body` is converted
/// to a delegate returning `output`, which that `T?` does not convert to implicitly (§10.6.1:
/// only to `U?` where `T` reaches `U`; a reference type `T` boxes to is a boxing conversion):
/// CS0266 where an explicit conversion exists (a numeric `U` or `U?`), else CS0029, both
/// checked against the .NET 10 compiler (2026-10-31). `None` where the conversion exists or
/// `body` is no `T?` of a C# primitive.
fn lifted_return_mismatch(body: &str, output: &str, modules: &Modules) -> Option<String> {
    let from = cs_type(body.strip_suffix('?')?).filter(|t| !matches!(t, CsType::String | CsType::Null))?;
    if body == output || implicit_between(body, output) {
        return None;
    }
    let target = output.strip_suffix('?').unwrap_or(output);
    match cs_type(target) {
        Some(to) if from.is_numeric() && to.is_numeric() => Some(format!(
            "Cannot implicitly convert type '{body}' to '{output}'. An explicit conversion exists (are you missing a cast?)"
        )),
        Some(_) => Some(format!("Cannot implicitly convert type '{body}' to '{output}'")),
        // A reference type the `T` boxes to takes it (by boxing); anything else does not.
        None => {
            let boxes = named_type_of(from.name(), modules).is_some_and(|t| boxing_targets(&t, modules).iter().any(|b| b == output));
            (!boxes && !output.contains("!!")).then(|| format!("Cannot implicitly convert type '{body}' to '{output}'"))
        }
    }
}

/// Every method type parameter a constructed parameter type binds, given one argument.
///
/// `IEnumerable<!!0>` against an argument that is (or implements) `IEnumerable<int>` yields
/// `[(0, "int")]`. The argument's own type is tried first and then everything it is
/// assignable to, because the operator is declared on the interface and the value is a
/// `List<int>`.
fn unify_type_argument(param: &str, arg: &Arg) -> Vec<(usize, String)> {
    std::iter::once(&arg.type_name)
        .chain(arg.assignable_to.iter())
        .find_map(|concrete| {
            let mut out = Vec::new();
            unify(param, concrete, &mut out).then_some(out)
        })
        .unwrap_or_default()
}

/// Structural match of a rendered parameter type against a rendered concrete type,
/// collecting what each `!!n` stood for. Names, not types: see the file header on why this
/// binder works in the one vocabulary both sides share.
fn unify(pattern: &str, concrete: &str, out: &mut Vec<(usize, String)>) -> bool {
    if let Some(index) = pattern.strip_prefix("!!").and_then(|n| n.parse::<usize>().ok()) {
        out.push((index, concrete.to_string()));
        return true;
    }
    // An array parameter, `!!0[]`: §12.6.3.9/.10 infer from an argument that is an array of
    // the same rank by its element type, so `Array.FindIndex(prices, p => p > 2)` fixes `T`
    // from a `decimal[]` in the first phase. Split on the outermost rank, which the rendered
    // name spells last (`int[][]` is an array of `int[]`); a different rank is not this type.
    if let Some((element, rank)) = split_array(pattern) {
        return split_array(concrete).is_some_and(|(c, r)| r == rank && unify(element, c, out));
    }
    // A nullable parameter, `!!0?` (`Nullable<T>`, rendered as C# spells it): §12.6.3.9/.10
    // infer from a `U?` argument by its `U`, so `Nullable.Compare(someInt, noneInt)` fixes `T`
    // as `int` (2026-10-26; it was CS0411). A `U` that is not nullable binds nothing here.
    if let Some(inner) = pattern.strip_suffix('?') {
        return concrete.strip_suffix('?').is_some_and(|c| unify(inner, c, out));
    }
    match (split_generic(pattern), split_generic(concrete)) {
        (Some((ph, pargs)), Some((ch, cargs))) => {
            ph == ch && pargs.len() == cargs.len() && pargs.iter().zip(&cargs).all(|(p, c)| unify(p, c, out))
        }
        // Neither is constructed: a plain name matches itself and binds nothing. A pattern
        // that is constructed where the concrete type is not (or the reverse) is not this
        // type at all.
        (None, None) => pattern == concrete,
        _ => false,
    }
}

/// `"int[,]"` -> `("int", 2)`, `"int[][]"` -> `("int[]", 1)`: an array name's element and its
/// outermost rank, and `None` for a name that is not an array.
fn split_array(name: &str) -> Option<(&str, usize)> {
    let inner = name.strip_suffix(']')?;
    let open = inner.rfind('[')?;
    let commas = &inner[open + 1..];
    if !commas.chars().all(|c| c == ',') || open == 0 {
        return None;
    }
    Some((&name[..open], commas.len() + 1))
}

/// `"IEnumerable<int>"` -> `("IEnumerable", ["int"])`, and `None` for a name with no
/// arguments. Splitting is bracket-aware, so `Dictionary<int, List<string>>` gives two.
fn split_generic(name: &str) -> Option<(&str, Vec<&str>)> {
    let open = name.find('<')?;
    if !name.ends_with('>') {
        return None;
    }
    let head = &name[..open];
    let inner = &name[open + 1..name.len() - 1];
    let mut args = Vec::new();
    let (mut depth, mut start) = (0usize, 0usize);
    for (i, c) in inner.char_indices() {
        match c {
            '<' => depth += 1,
            '>' => depth = depth.checked_sub(1)?,
            ',' if depth == 0 => {
                args.push(inner[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    args.push(inner[start..].trim());
    Some((head, args))
}

/// How many parameters the delegate a parameter is declared as takes, or `None` when the
/// parameter is not a delegate type at all.
///
/// **Read off the delegate's own `Invoke`, not off a table of BCL names.** `Func<T, TResult>`
/// puts its return type last and `Action<T>` has none, and a table that encoded that would be
/// a guess about every delegate outside it -- including the ones the debuggee declares. The
/// metadata says it exactly: `Invoke`'s signature, less the `this` that `method_arg_count`
/// counts.
fn delegate_arity(param: &str, modules: &Modules) -> Option<usize> {
    // The rendered name carries the arguments; metadata spells the same type with a `` ` ``
    // and their count, which is the name `find_type` knows it by.
    let metadata_name = match split_generic(param) {
        Some((head, args)) => format!("{head}`{}", args.len()),
        None => param.to_string(),
    };
    let (_, module, td) = modules.find_type(&metadata_name)?;
    // The declaring type has to be a delegate before `Invoke` means anything: a class of
    // one's own with a method called `Invoke` is an ordinary class.
    let base = module.metadata.type_def_props(td).ok()?.extends;
    let base_name = match base >> 24 {
        0x02 => module.metadata.type_def_full_name(base).ok(),
        0x01 => module.metadata.type_ref_full_name(base).ok(),
        _ => None,
    }?;
    if base_name != "System.MulticastDelegate" && base_name != "System.Delegate" {
        return None;
    }
    for md in module.metadata.enum_methods(td).ok()? {
        let Ok(props) = module.metadata.method_props(md) else { continue };
        if props.name == "Invoke" {
            // `method_arg_count` counts the receiver, and `Invoke` is an instance method.
            return types::method_arg_count(&props.signature).map(|n| n.saturating_sub(1));
        }
    }
    None
}

/// A delegate parameter's `Invoke`, rendered under the parameter's own type arguments:
/// `Func<!!0, !!1>` gives `(["!!0"], "!!1")`. Read from the delegate's metadata for the
/// reason `delegate_arity` gives -- which argument is the return is `Invoke`'s to say, not a
/// table of BCL names'.
fn delegate_signature(param: &str, modules: &Modules) -> Option<(Vec<String>, String)> {
    let (head, args) = split_generic(param)?;
    let (_, module, td) = modules.find_type(&format!("{head}`{}", args.len()))?;
    delegate_arity(param, modules)?;
    let names: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    for md in module.metadata.enum_methods(td).ok()? {
        let Ok(props) = module.metadata.method_props(md) else { continue };
        if props.name == "Invoke" {
            let inputs = types::method_param_types(&module.metadata, &props.signature, &names, &[]);
            let output = types::method_return_type_name(&module.metadata, &props.signature, &names, &[]);
            return Some((inputs, output));
        }
    }
    None
}

/// The `!!n` a rendered type still mentions that inference has not fixed.
fn unfixed<T>(pattern: &str, inferred: &[Option<(String, T)>]) -> Vec<usize> {
    placeholders(pattern).into_iter().filter(|i| inferred.get(*i).is_some_and(Option::is_none)).collect()
}

/// Every `!!n` in a rendered type, by index.
fn placeholders(pattern: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let mut rest = pattern;
    while let Some(at) = rest.find("!!") {
        let digits: String = rest[at + 2..].chars().take_while(char::is_ascii_digit).collect();
        if let Ok(n) = digits.parse() {
            out.push(n);
        }
        rest = &rest[at + 2 + digits.len()..];
    }
    out
}

/// A rendered type with every fixed `!!n` replaced by what it was fixed to. Token by token,
/// so `!!1` is never rewritten inside `!!10`.
fn substitute<T>(pattern: &str, inferred: &[Option<(String, T)>]) -> String {
    let mut out = String::new();
    let mut rest = pattern;
    while let Some(at) = rest.find("!!") {
        out.push_str(&rest[..at]);
        let digits: String = rest[at + 2..].chars().take_while(char::is_ascii_digit).collect();
        match digits.parse::<usize>().ok().and_then(|n| inferred.get(n)).and_then(Option::as_ref) {
            Some((spelt, _)) => out.push_str(spelt),
            None => {
                out.push_str("!!");
                out.push_str(&digits);
            }
        }
        rest = &rest[at + 2 + digits.len()..];
    }
    out.push_str(rest);
    out
}

/// The C# type of a lambda body, **by typing it, not by running it** (§12.6.3.7), and the
/// body's constant value where it is one -- which §10.2.11 needs, because `u + 1` is a `uint`
/// and `u + x` a `long`.
///
/// Running the body on a sample value to see what comes back was the tempting shortcut, and
/// it is wrong twice: `n => 10 / n` throws on the obvious sample, and `c ? 1 : 2L` would
/// report the type of whichever branch ran. So this types the subset that output inference
/// actually meets in a watch window -- literals, the lambda's own parameters, the primitive
/// operators under C#'s promotion rules, a conditional, a primitive cast and `string.Length`
/// -- and answers `None` for anything else, which leaves the type parameter unfixed and the
/// call refused with CS0411 rather than bound to a guess.
#[cfg(test)]
fn lambda_body_type(body: &Expr, params: &[(String, CsType)]) -> Option<(CsType, Option<CsValue>)> {
    lambda_body_type_with(body, params, &|_| None)
}

/// A lambda's parameters at the types its delegate gives them once inference has fixed them
/// (`fixed` substitutes what is fixed): a C# primitive, or since 2026-10-24 a type the
/// program or the framework declares, by its live type -- `p` in `people.Select(p => p.Age)`
/// is a `Linq.Person`. `None` while a parameter's type is unfixed or names nothing.
fn lambda_parameters(names: &[String], inputs: &[String], fixed: impl Fn(&str) -> String, modules: &Modules) -> Option<Vec<(String, LambdaParamType)>> {
    if names.len() != inputs.len() {
        return None;
    }
    let mut typed = Vec::with_capacity(inputs.len());
    for (name, input) in names.iter().zip(inputs) {
        let spelt = fixed(input);
        if spelt.contains("!!") {
            return None;
        }
        // A `T?` (`m` over an `int?[]`) is the `Nullable<T>` it is, typed by its declarations
        // (`m.Value` an `int`, `m.ToString()` a `string`) and as a lifted operand by
        // `lambda_body_type_lifted` (2026-10-31; it named nothing, so `Select(m => m + 1)` was
        // CS0411).
        typed.push((name.clone(), match cs_type(&spelt) {
            Some(ty) => LambdaParamType::Primitive(ty),
            None => LambdaParamType::Declared(inferred_type_of(&spelt, modules)?),
        }));
    }
    Some(typed)
}

/// A lambda parameter's type, for typing its body.
enum LambdaParamType {
    Primitive(CsType),
    Declared(ComPtr<ICorDebugType>),
}

/// The type of a lambda body as C# names it -- `int`, `string`, `Linq.Address` -- **by typing
/// it, never by running it** (§12.6.3.7, [`lambda_body_type`]'s rule). A member chain rooted
/// at a parameter of a declared type is typed by the members' declarations (a field's type, a
/// getter's return type, an array's `Length`), as the null-conditional walk types a chain it
/// does not evaluate; an operator over such members is typed by C#'s promotion rules once
/// each is a primitive (`p.Age * 2`). `None` for anything else, which leaves the type
/// argument unfixed and the call refused with CS0411 rather than bound to a guess.
fn lambda_result_type(body: &Expr, params: &[(String, LambdaParamType)], modules: &Modules) -> Option<String> {
    if let Some(ty) = declared_chain_type(body, params, modules) {
        return types::type_name(&ty, modules).ok();
    }
    let primitives: Vec<(String, CsType)> = params
        .iter()
        .filter_map(|(n, t)| match t {
            LambdaParamType::Primitive(ty) => Some((n.clone(), *ty)),
            LambdaParamType::Declared(_) => None,
        })
        .collect();
    let leaf = |e: &Expr| lifted_cs_type(&types::type_name(&declared_chain_type(e, params, modules)?, modules).ok()?);
    lambda_body_type_lifted(body, &primitives, &leaf).map(|(t, lifted, _)| spelt_type(t, lifted))
}

/// A rendered type as the lifted typer reads it: `int` is `(int, false)`, `int?` is
/// `(int, true)`; `None` for anything that is not a C# primitive or its `T?`.
fn lifted_cs_type(name: &str) -> Option<(CsType, bool)> {
    match name.strip_suffix('?') {
        Some(inner) => cs_type(inner).filter(|t| !matches!(t, CsType::String | CsType::Null)).map(|t| (t, true)),
        None => cs_type(name).map(|t| (t, false)),
    }
}

/// `int`, or `int?` for a lifted one.
fn spelt_type(ty: CsType, lifted: bool) -> String {
    if lifted {
        format!("{}?", ty.name())
    } else {
        ty.name().to_string()
    }
}

/// The declared type of `p`, `p.Home`, `p.Home.City`, `p.Name.Length` for a parameter `p`
/// of a declared type, read from declarations; `None` for any other shape.
fn declared_chain_type(expr: &Expr, params: &[(String, LambdaParamType)], modules: &Modules) -> Option<ComPtr<ICorDebugType>> {
    match &expr.kind {
        ExprKind::Paren(inner) => declared_chain_type(inner, params, modules),
        ExprKind::Ident { name, type_args } if type_args.is_empty() => match params.iter().find(|(n, _)| n == name)? {
            (_, LambdaParamType::Declared(ty)) => Some(ty.clone()),
            (_, LambdaParamType::Primitive(_)) => None,
        },
        ExprKind::Member { receiver, name, type_args, null_conditional: false } if type_args.is_empty() => {
            let ty = declared_chain_type(receiver, params, modules)?;
            declared_member_type(&ty, name, modules)
        }
        ExprKind::Invoke { .. } => lambda_call_type(expr, params, modules),
        _ => None,
    }
}

/// The type of an instance call in a lambda body, `p.ToString()` or `p.Name.Substring(1)`,
/// **by the declaration it binds to, never by running it** (§12.6.3.7's output type
/// inference, found 2026-10-26: `prices.Select(p => p.ToString())` was CS0411 because a call
/// had no type here). The receiver is any typed piece of the body -- a parameter of either
/// kind, a member chain, another call -- and each argument is typed the same way. The
/// candidates are the receiver type's own non-generic instance methods of the name (a
/// primitive's are its framework struct's, `int.ToString()` is `System.Int32`'s) whose
/// parameters take the arguments by identity or an implicit numeric conversion, and they
/// must agree on one return type. Anything else -- an extension method, a generic method, a
/// named argument, overloads that would need §12.6.4's betterness to choose between, `void` --
/// is `None`: the type argument stays unfixed and the call is refused with CS0411, not bound
/// to a guess.
fn lambda_call_type(expr: &Expr, params: &[(String, LambdaParamType)], modules: &Modules) -> Option<ComPtr<ICorDebugType>> {
    let ExprKind::Invoke { callee, args } = &expr.kind else { return None };
    let ExprKind::Member { receiver, name, type_args, null_conditional: false } = &callee.kind else { return None };
    if !type_args.is_empty() || args.iter().any(|a| a.name.is_some() || a.modifier.is_some()) {
        return None;
    }
    let receiver = class_type(&lambda_expression_type(receiver, params, modules)?, modules).ok()?;
    let arg_types = args
        .iter()
        .map(|a| types::type_name(&lambda_expression_type(&a.value, params, modules)?, modules).ok())
        .collect::<Option<Vec<String>>>()?;
    let all = candidates_on_type(&receiver, name, modules);
    let fitting: Vec<&Candidate> = all
        .iter()
        .filter(|c| !c.is_static && c.method_arity == 0 && c.shape.len() == arg_types.len())
        .filter(|c| c.shape.iter().zip(&arg_types).all(|(param, arg)| param == arg || implicit_between(arg, param)))
        .collect();
    let (first, rest) = fitting.split_first()?;
    let ty = return_type(first, &[], modules).ok()??;
    let name_of = |t: &ComPtr<ICorDebugType>| types::type_name(t, modules).ok();
    let agreed = rest.iter().all(|c| return_type(c, &[], modules).ok().flatten().is_some_and(|t| name_of(&t) == name_of(&ty)));
    agreed.then_some(ty)
}

/// A piece of a lambda body's type, as a live type: a member chain or a call by its
/// declarations ([`declared_chain_type`]), else an operator, literal or primitive parameter by
/// C#'s promotion rules, as the framework struct of the primitive it is.
fn lambda_expression_type(expr: &Expr, params: &[(String, LambdaParamType)], modules: &Modules) -> Option<ComPtr<ICorDebugType>> {
    if let Some(ty) = declared_chain_type(expr, params, modules) {
        return Some(ty);
    }
    let primitives: Vec<(String, CsType)> = params
        .iter()
        .filter_map(|(n, t)| match t {
            LambdaParamType::Primitive(ty) => Some((n.clone(), *ty)),
            LambdaParamType::Declared(_) => None,
        })
        .collect();
    let leaf = |e: &Expr| lifted_cs_type(&types::type_name(&declared_chain_type(e, params, modules)?, modules).ok()?);
    let (ty, lifted, _) = lambda_body_type_lifted(expr, &primitives, &leaf)?;
    inferred_type_of(&spelt_type(ty, lifted), modules)
}

/// The type a member of `ty` is declared with: an instance or static field's type, a
/// parameterless getter's return type, an array's or string's `Length`. `None` where the
/// type declares no such member or it is not one of these.
pub(super) fn declared_member_type(ty: &ComPtr<ICorDebugType>, name: &str, modules: &Modules) -> Option<ComPtr<ICorDebugType>> {
    let mut et = 0u32;
    com_call!(ty, GetType, &mut et).ok()?;
    if name == "Length" && (et == ELEMENT_TYPE_SZARRAY || et == ELEMENT_TYPE_STRING) {
        return instantiate::named_type("System.Int32", modules).ok();
    }
    let classed = class_type(ty, modules).ok()?;
    for (t, _, module_idx, td) in values::hierarchy(&classed, modules).ok()? {
        let module = modules.get(module_idx)?;
        let class_inst = types::type_parameters(&t).unwrap_or_default();
        for fd in module.metadata.enum_fields(td).ok()? {
            let Ok(f) = module.metadata.field_props(fd) else { continue };
            if f.name == name {
                let mut pos = 1usize; // FIELD (0x06), then the type
                return instantiate::type_from_sig(module, &f.signature, &mut pos, &class_inst, &[], modules).ok();
            }
        }
        let getters = declared_on(&t, &format!("get_{name}"), modules).unwrap_or_default();
        if let Some(getter) = getters.iter().find(|c| c.shape.is_empty() && c.method_arity == 0) {
            return return_type(getter, &[], modules).ok().flatten();
        }
    }
    None
}

/// [`lambda_body_type`], with `leaf` typing what its own subset does not: a member chain
/// rooted at a parameter of a declared type ([`lambda_result_type`]). A body that comes to a
/// `T?` is not typed here ([`lambda_body_type_lifted`] is the typer that knows one).
fn lambda_body_type_with(body: &Expr, params: &[(String, CsType)], leaf: &dyn Fn(&Expr) -> Option<CsType>) -> Option<(CsType, Option<CsValue>)> {
    let lifted_leaf = |e: &Expr| leaf(e).map(|t| (t, false));
    match lambda_body_type_lifted(body, params, &lifted_leaf)? {
        (ty, false, constant) => Some((ty, constant)),
        _ => None,
    }
}

/// The C# type of a lambda body, `T` or `T?` (the `bool`), and its constant value where it is
/// one -- **by typing it, never by running it**, as [`lambda_body_type`] does. `leaf` types a
/// member chain or a call by its declarations, and may answer a `T?`: a parameter of an
/// `int?[]`'s lambda is a `Nullable<int>` (2026-10-31). Over a `T?` operand the rules are the
/// lifted ones the fold applies to values (`fold::lifted_*`, §12.4.8, §12.15, §12.18): an
/// arithmetic, bitwise or shift operator and a unary one answer `T?` of `T`'s operator;
/// `== != < > <= >=` answer `bool`; `&&`/`||` and a `string` beside one are not typed; `??`
/// answers `A0` where the right converts to it, else `A`, else `B`; a cast to `U?` is a `U?`
/// and a cast to `U` a `U`. `None` for anything else.
fn lambda_body_type_lifted(
    body: &Expr,
    params: &[(String, CsType)],
    leaf: &dyn Fn(&Expr) -> Option<(CsType, bool)>,
) -> Option<(CsType, bool, Option<CsValue>)> {
    use super::primitive;
    use csharp_expr::ast::BinaryOp;
    let go = |e: &Expr| lambda_body_type_lifted(e, params, leaf);
    let converts = |from: CsType, to: CsType| from == to || primitive::implicit_numeric_conversion(from, to);
    match &body.kind {
        ExprKind::Paren(inner) | ExprKind::Checked(inner) | ExprKind::Unchecked(inner) => go(inner),
        ExprKind::Literal(lit) => primitive::literal(lit).ok().map(|v| (v.ty(), false, Some(v))),
        ExprKind::Ident { name, type_args } if type_args.is_empty() => match params.iter().find(|(n, _)| n == name) {
            Some((_, t)) => Some((*t, false, None)),
            None => leaf(body).map(|(t, lifted)| (t, lifted, None)),
        },
        ExprKind::Unary { op, operand } => {
            let (ty, lifted, constant) = go(operand)?;
            if lifted {
                return Some((primitive::unary_type(*op, ty, None).ok()?, true, None));
            }
            let out = primitive::unary_type(*op, ty, constant.as_ref()).ok()?;
            let folded = constant.and_then(|v| primitive::unary(*op, &primitive::Operand::constant(v)).ok());
            Some((out, false, folded))
        }
        ExprKind::Binary { op, left, right } => {
            let (lt, ll, lc) = go(left)?;
            let (rt, rl, rc) = go(right)?;
            if ll || rl {
                if lt == CsType::String || rt == CsType::String || matches!(op, BinaryOp::LogicalAnd | BinaryOp::LogicalOr) {
                    return None;
                }
                // The null literal takes the other operand's `T`.
                let ua = if lt == CsType::Null { rt } else { lt };
                let ub = if rt == CsType::Null { lt } else { rt };
                let ty = primitive::binary_type(*op, ua, None, ub, None).ok()?;
                return Some(match op {
                    BinaryOp::Equal | BinaryOp::NotEqual | BinaryOp::Less | BinaryOp::Greater | BinaryOp::LessOrEqual | BinaryOp::GreaterOrEqual => {
                        (CsType::Bool, false, None)
                    }
                    _ => (ty, true, None),
                });
            }
            let out = primitive::binary_type(*op, lt, lc.as_ref(), rt, rc.as_ref()).ok()?;
            let folded = match (lc, rc) {
                (Some(l), Some(r)) => primitive::binary(*op, &primitive::Operand::constant(l), &primitive::Operand::constant(r)).ok(),
                _ => None,
            };
            Some((out, false, folded))
        }
        ExprKind::Conditional { condition, when_true, when_false } => {
            let (ct, cl, _) = go(condition)?;
            if ct != CsType::Bool || cl {
                return None;
            }
            let (a, al, ac) = go(when_true)?;
            let (b, bl, bc) = go(when_false)?;
            if al || bl {
                // §12.18 with a `T?` branch: the branch the other converts to; the null
                // literal converts to any `T?`, a `T?` never to a `U`.
                let to = |from: CsType, from_lifted: bool, to: CsType, to_lifted: bool| {
                    to_lifted && (from == CsType::Null || (!(from_lifted && !to_lifted) && converts(from, to)))
                };
                return if to(b, bl, a, al) {
                    Some((a, true, None))
                } else if to(a, al, b, bl) {
                    Some((b, true, None))
                } else {
                    None
                };
            }
            // §12.18: the type one branch converts to implicitly, a constant branch taken at
            // the other's type where it fits.
            Some((primitive::branch_type(a, ac.as_ref(), b, bc.as_ref())?, false, None))
        }
        // `a ?? b` with a `T?` `a` (§12.15); any other `??` is not typed here.
        ExprKind::Coalesce { left, right } => {
            let (a, al, _) = go(left)?;
            let (b, bl, _) = go(right)?;
            if !al || b == CsType::String {
                return None;
            }
            if !bl && b != CsType::Null && converts(b, a) {
                Some((a, false, None))
            } else if b == CsType::Null || (bl && converts(b, a)) {
                Some((a, true, None))
            } else if converts(a, b) {
                Some((b, bl, None))
            } else {
                None
            }
        }
        ExprKind::Cast { ty, operand } => {
            // `(long?)m`: a nullable conversion, typed as the fold's arm checks it.
            if let Some(target) = fold::nullable_primitive_type(ty) {
                let (from, _, _) = go(operand)?;
                if from != CsType::Null && (from == CsType::String || (from == CsType::Bool) != (target == CsType::Bool)) {
                    return None;
                }
                return Some((target, true, None));
            }
            let csharp_expr::ast::TypeRefKind::Predefined(keyword) = &ty.kind else { return None };
            if ty.nullable || !ty.array_ranks.is_empty() || ty.pointer_depth != 0 {
                return None;
            }
            let target = CsType::from_keyword(*keyword)?;
            let (_, lifted, constant) = go(operand)?;
            if lifted {
                return Some((target, false, None));
            }
            Some((target, false, constant.and_then(|v| primitive::cast(target, &v).ok())))
        }
        ExprKind::Member { receiver, name, type_args, null_conditional: false } if name == "Length" && type_args.is_empty() => {
            match go(receiver) {
                Some((ty, false, _)) => (ty == CsType::String).then_some((CsType::Int, false, None)),
                Some(_) => None,
                None => leaf(body).map(|(t, lifted)| (t, lifted, None)),
            }
        }
        // A member or a call, by its declarations: `m.Value`, `m.GetValueOrDefault()`.
        ExprKind::Member { .. } | ExprKind::Invoke { .. } => leaf(body).map(|(t, lifted)| (t, lifted, None)),
        _ => None,
    }
}

/// The live type a rendered C# name denotes: a keyword through its framework name, anything
/// else by full name. A constructed name has no answer here and the caller treats that as
/// "not inferred", which refuses rather than guessing.
fn named_type_of(spelt: &str, modules: &Modules) -> Option<ComPtr<ICorDebugType>> {
    let full = instantiate::framework_name(spelt).unwrap_or(spelt);
    instantiate::named_type(full, modules).ok()
}

/// Whether `candidate`'s last parameter is C#'s `params` and `given` arguments could be its
/// expanded form: every fixed parameter filled, zero or more left to gather. The metadata is
/// asked only for a last parameter that is spelt as a collection.
fn takes_params(candidate: &Candidate, given: usize, modules: &Modules) -> bool {
    let declared = candidate.shape.len();
    declared > 0
        && given + 1 >= declared
        && candidate.shape.last().is_some_and(|last| last.ends_with(']') || last.ends_with('>'))
        && modules.get(candidate.module_idx).is_some_and(|m| m.metadata.is_params(candidate.token, declared as u32))
}

/// For a `params` candidate given exactly one argument where its collection goes, which does
/// not reach the collection by a conversion [`conversion`] models: the conversion by which C#
/// passes it **in the normal form** all the same, as a sentence, or `None` where there is
/// none and the argument is an element of the expanded form.
///
/// These are what keeps the expanded form from answering for a call that is not one:
/// `Count(params ReadOnlySpan<object> items)` handed a `string[]` receives its elements (an
/// array converts to a span of its element type, and of a base of it), not a span of one
/// array; a type with an `implicit operator int[]` handed to `params int[]` is converted.
fn uncarried_normal_form(normal: &Bound, args: &[Arg], kind: ParamsKind, modules: &Modules) -> Option<String> {
    let (last, fixed) = args.split_last()?;
    if normal.params.len() != args.len() || !fixed.iter().enumerate().all(|(i, a)| normal.conversion(i, a).is_some()) {
        return None;
    }
    let collection = normal.params.last()?;
    let (element, _) = params_collection(collection)?;
    // By the argument's declared type where a `params` call asked it ([`Declared`]): an
    // `object` holding a `string[]` is one element to C#, whatever it holds.
    let (type_name, assignable_to) = match &last.declared {
        Declared::As { type_name, assignable_to } => (type_name, assignable_to),
        _ => (&last.type_name, &last.assignable_to),
    };
    if kind != ParamsKind::Array {
        let array = format!("{element}[]");
        // An array to a span of its elements (`Span<T>`'s and `ReadOnlySpan<T>`'s
        // `op_Implicit(T[])`); to a `ReadOnlySpan` of a base of them too (C# 14's span
        // conversions, over array covariance).
        if *type_name == array || (kind == ParamsKind::ReadOnlySpan && assignable_to.contains(&array)) {
            return Some(format!("an array converted to the span ('{type_name}' to '{collection}')"));
        }
        if kind == ParamsKind::ReadOnlySpan && element == "char" && type_name == "string" {
            return Some(format!("a string converted to the span of its characters ('{collection}')"));
        }
        // One span to another (`Span<T>` to `ReadOnlySpan<T>`, a span of a derived type):
        // none of it modelled, so a span argument is never taken for an element.
        if type_name.starts_with("System.Span<") || type_name.starts_with("System.ReadOnlySpan<") {
            return Some(format!("a span converted to the span ('{type_name}' to '{collection}')"));
        }
    }
    // A user-defined implicit conversion to the collection type (§10.5.4), which the normal
    // form's applicability counts (§12.6.4.2 asks for *an* implicit conversion).
    match user_conversion(&source_of(last), last.ty.as_ref(), collection, modules) {
        Ok(None) => None,
        Ok(Some(_)) | Err(_) => Some(format!("converted by a user-defined conversion from '{}' to '{collection}'", last.type_name)),
    }
}

/// What the declared type of the one argument standing where a `params` collection goes says
/// of a normal form that applies by the type of its value.
enum ByDeclaration {
    /// The normal form, as the value's type said.
    Collection,
    /// Declared as something that does not convert to the collection: to C# the normal form
    /// does not apply (the sentence is the candidate's reason, should nothing else apply).
    NotCollection(String),
    /// `null` where the collection is a span: C#'s normal form, through `null` as an array
    /// converted to an empty span -- not the null reference a span parameter cannot hold.
    NullToSpan(String),
    /// Not known, and both forms would apply: refused with this sentence.
    Undecided(String),
}

fn by_declaration(normal: &Bound, args: &[Arg]) -> ByDeclaration {
    let (Some(last), Some(collection)) = (args.last(), normal.params.last()) else { return ByDeclaration::Collection };
    let Some((element, kind)) = params_collection(collection) else { return ByDeclaration::Collection };
    if kind != ParamsKind::Array && last.type_name == "<null>" {
        return ByDeclaration::NullToSpan(format!("null converted to an empty span ('{collection}')"));
    }
    if !matches!(last.value, Carried::Live(_)) {
        return ByDeclaration::Collection;
    }
    match &last.declared {
        Declared::Unasked => ByDeclaration::Collection,
        Declared::As { type_name, assignable_to } if type_name == collection || assignable_to.contains(collection) => ByDeclaration::Collection,
        Declared::As { type_name, .. } => {
            ByDeclaration::NotCollection(format!("argument {}: cannot convert from '{type_name}' to '{collection}'", args.len() - usize::from(normal.candidate.extension)))
        }
        // The value would also do as one element: which call this is, only the declaration says.
        Declared::Unknown if conversion(last, &element, None).is_some() => ByDeclaration::Undecided(format!(
            "its last argument holds a '{}', which '{}' takes both as its 'params' collection ('{collection}') and as one element of it; C# decides by the argument's declared type, which is not known here",
            last.type_name, normal.candidate.declaring
        )),
        Declared::Unknown => ByDeclaration::Collection,
    }
}

/// C# 12.6.4: the applicable candidates, then the best of them.
fn resolve_overload<'a>(
    candidates: &'a [Candidate],
    explicit: &[(String, ComPtr<ICorDebugType>)],
    args: &[Arg],
    name: &str,
    lead: &str,
    modules: &Modules,
) -> Result<Bound<'a>> {
    let mut bound = Vec::new();
    let mut unbound: Option<String> = None;
    // A candidate whose `params` parameter gathers into a collection this does not build
    // (`params IEnumerable<T>`, `params List<T>`: C# 13), where these arguments could be its
    // expanded form. C# might choose it, so nothing is chosen here: see below.
    let mut ungathered: Option<&Candidate> = None;
    // A `params` candidate whose form the declared type of the last argument would decide,
    // where that type is not known ([`by_declaration`]).
    let mut undecided: Option<String> = None;
    for candidate in candidates {
        let mut normal = bind(candidate, explicit, args, name, None, modules);
        // **The expanded form of a `params` parameter, only where the normal form does not
        // apply** (§12.6.4.2; built 2026-11-13, refused by name since 2026-11-02): `Sum(numbers)`
        // and `Sum(null)` pass the array; `Sum(1, 2, 3)`, `Sum()` and `"a,b".Split(',')`
        // gather. Both forms of one candidate never compete.
        let mut expanded = None;
        let mut normal_applies = normal.as_ref().is_ok_and(|b| b.applicable(args));
        // One argument where the collection goes, and the normal form applies *by the type of
        // the value it holds*: C# asks its declared type ([`Declared`]).
        if normal_applies && args.len() == candidate.shape.len() && takes_params(candidate, args.len(), modules) {
            match by_declaration(normal.as_ref().expect("applies"), args) {
                ByDeclaration::Collection => {}
                ByDeclaration::NotCollection(why) => {
                    normal = Err(why);
                    normal_applies = false;
                }
                ByDeclaration::NullToSpan(how) => {
                    let Ok(b) = normal else { unreachable!() };
                    bound.push(Bound { form: Form::Converted(how), ..b });
                    continue;
                }
                ByDeclaration::Undecided(why) => {
                    undecided.get_or_insert(why);
                    continue;
                }
            }
        }
        if !normal_applies && takes_params(candidate, args.len(), modules) {
            let count = args.len() + 1 - candidate.shape.len();
            match candidate.shape.last().and_then(|last| params_collection(last)) {
                Some((_, kind)) => {
                    // One argument where the collection goes, reaching it by a conversion
                    // this does not carry: C#'s normal form, not an element.
                    if let (1, Ok(b)) = (count, &normal) {
                        if let Some(how) = uncarried_normal_form(b, args, kind, modules) {
                            let Ok(b) = normal else { unreachable!() };
                            bound.push(Bound { form: Form::Converted(how), ..b });
                            continue;
                        }
                    }
                    match bind(candidate, explicit, args, name, Some(count), modules) {
                        Ok(b) => expanded = Some(b),
                        Err(why) => {
                            unbound.get_or_insert(why);
                        }
                    }
                }
                None => {
                    ungathered.get_or_insert(candidate);
                }
            }
        }
        match normal {
            Ok(b) => bound.push(b),
            Err(why) => {
                unbound.get_or_insert(why);
            }
        }
        bound.extend(expanded);
    }
    if let Some(c) = ungathered {
        return Err(Error::Unsupported(format!(
            "{lead}'{}.{name}' takes a 'params' argument list of a collection type that is neither an array nor a span ('{}'), and a call in its expanded form is built by the compiler from calls of its own, which is not evaluated",
            c.declaring,
            c.shape.last().map(String::as_str).unwrap_or_default()
        )));
    }
    if let Some(why) = undecided {
        return Err(Error::Unsupported(format!("{lead}{why}")));
    }
    // Indices into `bound`, so the chosen one can be moved out at the end.
    let applicable: Vec<usize> = (0..bound.len()).filter(|&i| bound[i].applicable(args)).collect();
    // The one chosen, unless it is the normal form through a conversion that is not carried.
    let chosen = |bound: Vec<Bound<'a>>, i: usize| match &bound[i].form {
        Form::Converted(how) => Err(Error::Unsupported(format!(
            "{lead}its last argument is passed as the 'params' collection of '{}.{name}({})' itself, {how}, and that conversion is not evaluated",
            bound[i].candidate.declaring,
            bound[i].params.join(", ")
        ))),
        _ => Ok(take(bound, i)),
    };

    match applicable.len() {
        0 => {
            // A candidate that could not even be bound -- wrong number of type arguments,
            // an inference that did not settle -- is named before an argument mismatch
            // is, because it is the earlier mistake and C# reports it first.
            if bound.is_empty() {
                if let Some(why) = unbound {
                    return Err(Error::Message(format!("{lead}{why}")));
                }
            }
            // Two different mistakes, and C# has two different messages for them. (A `params`
            // candidate was tried in its expanded form above, so neither message is said of a
            // call that only needed gathering -- as both were until 2026-11-02.)
            if let Some(b) = bound.iter().find(|b| b.params.len() == args.len()) {
                // CS1503, which names *which* argument and both types. "No overload takes
                // arguments of these types" is true and leaves the reader to work out
                // which one, from a list they cannot see.
                let (i, param) = b
                    .params
                    .iter()
                    .enumerate()
                    .find(|(i, _)| b.conversion(*i, &args[*i]).is_none())
                    .map(|(i, p)| (i + 1, p.clone()))
                    .unwrap_or((1, String::new()));
                // An extension method's first argument is the receiver, which the user
                // did not write as an argument; C# says CS1929 about it. The clause
                // matches CS1061's so a reader sees the same sentence either way.
                if b.candidate.extension && i == 1 {
                    return Err(Error::Message(format!(
                        "'{}' does not contain a definition for '{name}' and the best extension method overload '{}.{name}({})' requires a receiver of type '{param}'",
                        args[0].type_name,
                        b.candidate.declaring,
                        b.params.join(", ")
                    )));
                }
                let shown = if b.candidate.extension { i - 1 } else { i };
                // A `T?` reaching a reference type `T` boxes to is applicable (2026-10-31,
                // `typed_arg`); one that reaches none is the compiler's CS1503, below.
                Err(Error::Message(format!(
                    "{lead}argument {shown}: cannot convert from '{}' to '{param}'",
                    args[i - 1].type_name
                )))
            } else {
                let count = args.len() - usize::from(candidates.iter().any(|c| c.extension));
                Err(Error::Message(format!(
                    "No overload for method '{name}' takes {count} arguments"
                )))
            }
        }
        1 => chosen(bound, applicable[0]),
        _ => {
            // Better than every other, by C# 12.6.4.3: not worse on any argument, and
            // better on at least one.
            let best = applicable
                .iter()
                .copied()
                .find(|&i| {
                    applicable
                        .iter()
                        .all(|&j| i == j || better(&bound[i], &bound[j], args, modules) == Ordering::Less)
                });
            match best {
                Some(i) => chosen(bound, i),
                // No best among candidates one of which is applicable only through a
                // conversion this does not model: its rank here is a stand-in (C# 14 ranks
                // a span conversion by rules of its own), so "ambiguous" would be this
                // binder's claim about C#, not C#'s. Refused as what it is.
                None if applicable.iter().any(|&i| matches!(bound[i].form, Form::Converted(_))) => {
                    let i = applicable.iter().copied().find(|&i| matches!(bound[i].form, Form::Converted(_))).expect("one is");
                    let Form::Converted(how) = &bound[i].form else { unreachable!() };
                    Err(Error::Unsupported(format!(
                        "{lead}which overload of '{name}' C# calls depends on a conversion of its last argument that is not evaluated ('{}.{name}({})' would take it as its 'params' collection itself, {how})",
                        bound[i].candidate.declaring,
                        bound[i].params.join(", ")
                    )))
                }
                None => Err(Error::Message(format!(
                    "{lead}the call is ambiguous between {}",
                    applicable
                        .iter()
                        .map(|&i| format!("'{}.{name}({})'", bound[i].candidate.declaring, bound[i].signature()))
                        .collect::<Vec<_>>()
                        .join(" and ")
                ))),
            }
        }
    }
}

/// Move the chosen binding out of the list it was found in.
fn take(bound: Vec<Bound<'_>>, index: usize) -> Bound<'_> {
    bound.into_iter().nth(index).expect("the index came from the same vector")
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

fn conversion(arg: &Arg, param: &str, delegate_arity: Option<usize>) -> Option<Conversion> {
    // **A lambda converts to a delegate whose `Invoke` takes as many parameters as it
    // writes, and to nothing else** (C# §10.7). That is not a detail: `Enumerable.Where`
    // declares `Func<T, bool>` and `Func<T, int, bool>` on the same name, so without the
    // count `nums.Where(n => n > 3)` is ambiguous between two overloads of which exactly one
    // is right. The parameter types the lambda's own parameters take are still not checked
    // here -- the value the debuggee passes carries its type -- so this is C#'s first phase
    // and not its whole inference.
    if let Carried::Lambda(lambda) = &arg.value {
        return (delegate_arity? == lambda.parameters.len()).then_some(Conversion::Implicit);
    }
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
    // §10.6.1, the implicit nullable conversions (2026-10-26): a `T` or a `T?` reaches a `U?`
    // parameter where `T` reaches `U` -- identity, an implicit numeric conversion, or a constant
    // that fits -- and a `T?` reaches nothing that is not nullable. Primitive `T` only.
    if let Some(to) = param.strip_suffix('?').and_then(cs_type).filter(|t| *t != CsType::String) {
        let from = arg.type_name.strip_suffix('?').unwrap_or(&arg.type_name);
        let from = cs_type(from).filter(|t| !matches!(t, CsType::String | CsType::Null))?;
        if from == to || primitive::implicit_numeric_conversion(from, to) {
            return Some(Conversion::Implicit);
        }
        return match &arg.value {
            Carried::Computed(v) if arg.constant => primitive::constant_converts(v, to).then_some(Conversion::Implicit),
            _ => None,
        };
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
fn better(a: &Bound, b: &Bound, args: &[Arg], modules: &Modules) -> Ordering {
    let mut any_better = false;
    for (i, ((pa, pb), arg)) in a.params.iter().zip(&b.params).zip(args).enumerate() {
        let (ca, cb) = (a.conversion(i, arg), b.conversion(i, arg));
        // `null` where one candidate takes the array and the other, in its normal form, the
        // span an array converts to: the array is the better conversion target (§12.6.4.7: it
        // converts to the span and not back), so `Both(null)` is the array overload handed a
        // null array.
        if arg.type_name == "<null>" && i + 1 == a.params.len() {
            match (&a.form, &b.form) {
                (Form::Normal, Form::Converted(_)) if split_array(pa).is_some() => {
                    any_better = true;
                    continue;
                }
                (Form::Converted(_), Form::Normal) if split_array(pb).is_some() => return Ordering::Greater,
                _ => {}
            }
        }
        match (ca, cb) {
            (Some(x), Some(y)) if x < y => any_better = true,
            (Some(x), Some(y)) if x > y => return Ordering::Greater,
            // Equal rank, and the argument is a lambda: §12.6.4.5's clause for one. Of two
            // delegates with the same parameter list, the better is the one whose return
            // type the lambda's *inferred* return type converts to better -- identity
            // first. `Enumerable.Max` declares `Func<T, int>`, `Func<T, int?>`, `Func<T,
            // long>` and seven more on one name, and `w => w.Length` fits every one of
            // them by arity; only this rule makes it the `int` one.
            (Some(_), Some(_)) if matches!(arg.value, Carried::Lambda(_)) => {
                let Carried::Lambda(lambda) = &arg.value else { unreachable!() };
                match better_delegate_for_lambda(lambda, pa, pb, modules) {
                    Some(Ordering::Less) => any_better = true,
                    Some(Ordering::Greater) => return Ordering::Greater,
                    _ => {}
                }
            }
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
                // A primitive against a type it reaches only by boxing (2026-10-25): the
                // primitive converts to the boxing target and nothing converts back
                // implicitly, so `F(long)` beats `F(object)` for an `int`; against an
                // interface `long` does not implement, neither is better (CS0121).
                (Some(_), None) if boxes_to(pa, pb, modules) => any_better = true,
                (None, Some(_)) if boxes_to(pb, pa, modules) => return Ordering::Greater,
                // Two reference targets: everything converts to `object`, so any other
                // target is better than it.
                (None, None) if pb == "object" && pa != "object" => any_better = true,
                (None, None) if pa == "object" && pb != "object" => return Ordering::Greater,
                // Two other reference targets, one reaching the other: §12.6.4.7, the one
                // that converts implicitly to the other and not back. `IEnumerable<T>`
                // beats the non-generic `IEnumerable` it extends, which is how C# picks
                // `Enumerable.Any<T>` for `Request.Headers.Any()` over a non-generic
                // `Any(IEnumerable)` (2026-11-01: EF Core's internal copies, found on
                // Jellyfin, made it "ambiguous"). Unrelated targets stay a tie.
                (None, None) => match (reference_converts(pa, pb, modules), reference_converts(pb, pa, modules)) {
                    (true, false) => any_better = true,
                    (false, true) => return Ordering::Greater,
                    _ => {}
                },
                _ => {}
            },
            _ => return Ordering::Greater,
        }
    }
    if any_better {
        return Ordering::Less;
    }
    // §12.6.4.3's last tie-break: **a non-generic method is better than a generic one** when
    // the parameter types are otherwise indistinguishable. `Enumerable` declares both
    // `Max(IEnumerable<int>)` and `Max<TSource>(IEnumerable<TSource>)`, and once `TSource`
    // is inferred as `int` the two render identically and every conversion ranks the same --
    // so without this `nums.Max()` is ambiguous between a method and itself, which is what
    // a reader sees and cannot act on.
    match (a.candidate.method_arity, b.candidate.method_arity) {
        (0, n) if n > 0 => return Ordering::Less,
        (n, 0) if n > 0 => return Ordering::Greater,
        _ => {}
    }
    // The next two, **for a `params` parameter** (2026-11-13), where the two parameter lists
    // these arguments meet are the same: a method applicable in its normal form is better
    // than one applicable only in its expanded form (`Tell(string, object)` over
    // `Tell(string, params object[])` for `Tell("x", 1)`); and of two expanded forms, the one
    // that declares more parameters, i.e. gathers fewer arguments.
    let same_lists = a.params == b.params;
    if same_lists {
        match (a.expanded(), b.expanded()) {
            (false, true) => return Ordering::Less,
            (true, false) => return Ordering::Greater,
            (true, true) => match a.candidate.shape.len().cmp(&b.candidate.shape.len()) {
                Ordering::Greater => return Ordering::Less,
                Ordering::Less => return Ordering::Greater,
                Ordering::Equal => {}
            },
            (false, false) => {}
        }
    }
    // And C# 13's, for two expanded forms that differ only in the collection gathered into:
    // a span is better than an array of the same elements, and `ReadOnlySpan<T>` than
    // `Span<T>` (the collection-expression rule, which is what makes `string.Join(",", a, b)`
    // the `params ReadOnlySpan<object?>` overload .NET 9 added beside `params object?[]`).
    // Collections of different element types are left a tie.
    if let (true, Form::Expanded { element: ea, kind: ka, .. }, Form::Expanded { element: eb, kind: kb, .. }) = (same_lists, &a.form, &b.form) {
        if ea == eb {
            match (ka, kb) {
                (ParamsKind::ReadOnlySpan, ParamsKind::Span | ParamsKind::Array) | (ParamsKind::Span, ParamsKind::Array) => return Ordering::Less,
                (ParamsKind::Span | ParamsKind::Array, ParamsKind::ReadOnlySpan) | (ParamsKind::Array, ParamsKind::Span) => return Ordering::Greater,
                _ => {}
            }
        }
    }
    // §12.6.4.3's next tie-break, **more specific parameter types**, compared on the
    // declared shapes -- the ones that still carry `!!n` where the method's own type
    // parameter stands. A type parameter is less specific than anything else, and a
    // constructed type is more specific than another when an argument is and none is
    // less. `Max<TSource>(…, Func<TSource, int>)` beats `Max<TSource, TResult>(…,
    // Func<TSource, TResult>)` once `TResult` is inferred as `int` and the two render the
    // same: the first says `int` itself, the second only learnt it.
    let mut a_more = false;
    let mut b_more = false;
    for (pa, pb) in a.candidate.shape.iter().zip(&b.candidate.shape) {
        match specificity(pa, pb) {
            Ordering::Less => a_more = true,
            Ordering::Greater => b_more = true,
            Ordering::Equal => {}
        }
    }
    match (a_more, b_more) {
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        _ => Ordering::Equal,
    }
}

/// Whether the reference type named `from` converts implicitly to the one named `to`: `to` is
/// among its bases and interfaces as [`base_type_names_of_type`] lists them. Either name not
/// denoting a loaded type is `false`, which leaves a tie, never a pick.
fn reference_converts(from: &str, to: &str, modules: &Modules) -> bool {
    inferred_type_of(from, modules).is_some_and(|t| is_reference(&t) && base_type_names_of_type(&t, modules).iter().any(|b| b == to))
}

/// Whether the C# primitive `from` converts to `to` by boxing (§10.2.9).
/// `string` is the one C# primitive that is a reference: it reaches `object` by a reference
/// conversion, and that is all this is asked about it.
fn boxes_to(from: &str, to: &str, modules: &Modules) -> bool {
    if from == "string" {
        return to == "object";
    }
    named_type_of(from, modules).is_some_and(|t| boxing_targets(&t, modules).iter().any(|b| b == to))
}

/// §12.6.4.3 "more specific", on two declared parameter shapes: `Less` when the first is
/// more specific, `Greater` when the second is, `Equal` when neither -- including the
/// shapes this does not compare, an array against an array, which stay a tie and so an
/// ambiguity rather than a pick.
fn specificity(pa: &str, pb: &str) -> Ordering {
    if pa == pb {
        return Ordering::Equal;
    }
    match (pa.starts_with("!!"), pb.starts_with("!!")) {
        (true, false) => return Ordering::Greater,
        (false, true) => return Ordering::Less,
        (true, true) => return Ordering::Equal,
        (false, false) => {}
    }
    match (split_generic(pa), split_generic(pb)) {
        (Some((ha, aa)), Some((hb, ab))) if ha == hb && aa.len() == ab.len() => {
            let (mut a_more, mut b_more) = (false, false);
            for (x, y) in aa.iter().zip(&ab) {
                match specificity(x, y) {
                    Ordering::Less => a_more = true,
                    Ordering::Greater => b_more = true,
                    Ordering::Equal => {}
                }
            }
            match (a_more, b_more) {
                (true, false) => Ordering::Less,
                (false, true) => Ordering::Greater,
                _ => Ordering::Equal,
            }
        }
        _ => Ordering::Equal,
    }
}

/// C# §12.6.4.5, the clause for a lambda argument. Two delegate types with identical
/// parameter lists; the lambda's return type is **inferred by typing its body** under
/// those parameters (`lambda_body_type`, never by running it), and the better delegate is
/// the one whose return type that type converts to better (§12.6.4.7): identity beats an
/// implicit conversion, and between two implicit ones the narrower target wins -- `int`
/// over `long`, `int` over `int?`. `None` where the rule does not apply: different
/// parameter lists, a parameter type the typer has no vocabulary for, or a body outside
/// the typed subset, all of which leave the pair as ambiguous as they were.
fn better_delegate_for_lambda(lambda: &LambdaArg, pa: &str, pb: &str, modules: &Modules) -> Option<Ordering> {
    let (inputs_a, return_a) = delegate_signature(pa, modules)?;
    let (inputs_b, return_b) = delegate_signature(pb, modules)?;
    if inputs_a != inputs_b || inputs_a.len() != lambda.parameters.len() {
        return None;
    }
    let typed = lambda_parameters(&lambda.parameters, &inputs_a, |input| input.to_string(), modules)?;
    let inferred = lambda_result_type(&lambda.body, &typed, modules)?;
    let x = inferred.as_str();
    match (return_a == x, return_b == x) {
        (true, false) => return Some(Ordering::Less),
        (false, true) => return Some(Ordering::Greater),
        (true, true) => return Some(Ordering::Equal),
        (false, false) => {}
    }
    // §12.6.4.7, better conversion target: `T1` is better than `T2` when `T1` converts
    // implicitly to `T2` and `T2` does not convert to `T1`.
    let a_to_b = implicit_between(&return_a, &return_b);
    let b_to_a = implicit_between(&return_b, &return_a);
    Some(match (a_to_b, b_to_a) {
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        _ => Ordering::Equal,
    })
}

/// Whether an implicit conversion exists between two rendered primitive types, with `T?`
/// understood: a `T` lifts to `T?` and to any `U?` it converts to, and a `T?` never
/// converts to a non-nullable. Anything outside the primitive vocabulary is `false`,
/// which keeps the pair a tie rather than a pick.
fn implicit_between(from: &str, to: &str) -> bool {
    let (from_inner, from_nullable) = match from.strip_suffix('?') {
        Some(inner) => (inner, true),
        None => (from, false),
    };
    let (to_inner, to_nullable) = match to.strip_suffix('?') {
        Some(inner) => (inner, true),
        None => (to, false),
    };
    if from_nullable && !to_nullable {
        return false;
    }
    match (cs_type(from_inner), cs_type(to_inner)) {
        (Some(f), Some(t)) => f == t || primitive::implicit_numeric_conversion(f, t),
        _ => false,
    }
}

/// The frame's declaring type and every type enclosing it, innermost first, each under
/// the arguments the frame is running under.
///
/// A nested type's generic parameter list is its enclosing type's followed by its own, so
/// an enclosing type's arguments are a prefix of the frame's class arguments — which is
/// what lets `Program` be built from a frame inside `Program.TestGeneric<int, string>`
/// without asking the runtime a second time.
///
/// A display's scope (`frames::TypeScope`) is its type's: the type itself as the value has it,
/// then the types enclosing it.
pub(super) fn enclosing_types_of(frame: &FrameInfo, modules: &Modules) -> Vec<ComPtr<ICorDebugType>> {
    enclosing_types(frame, modules)
}

fn enclosing_types(frame: &FrameInfo, modules: &Modules) -> Vec<ComPtr<ICorDebugType>> {
    let mut out = Vec::new();
    let Some(class) = frame.declaring_class() else { return out };
    let Ok((module, td)) = modules.for_class(&class) else { return out };
    let (class_args, _) = instantiate::frame_type_parameters(frame, modules).unwrap_or_default();
    let mut classes = vec![(class, td)];
    let mut current = td;
    while let Some(outer) = module.metadata.enclosing_type(current) {
        match com_get!(module.raw, GetClassFromToken => ICorDebugClass, outer) {
            Ok(c) => classes.push((c, outer)),
            Err(_) => break,
        }
        current = outer;
    }
    for (i, (class, td)) in classes.into_iter().enumerate() {
        if let (0, Some(scope)) = (i, &frame.scope) {
            out.push(scope.ty.clone());
            continue;
        }
        let arity = module.metadata.generic_param_names(td).unwrap_or_default().len();
        let args = if class_args.len() >= arity { &class_args[..arity] } else { &class_args[..0] };
        if let Ok(ty) = instantiate::instantiate(&class, args, modules) {
            out.push(ty);
        }
    }
    out
}

/// A type's name as C# spells it, for a message a person reads. The metadata name is
/// `System.Collections.Generic.List`1`, backtick and arity included, which is the right
/// name in a token table and the wrong one in a watch window.
fn type_display_name(ty: &ComPtr<ICorDebugType>, modules: &Modules) -> String {
    types::type_name(ty, modules).unwrap_or_default()
}

pub(super) fn cs_type(name: &str) -> Option<CsType> {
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

    // A lambda is not evaluated to become an argument -- there is nothing to evaluate until
    // something calls it -- so it is recognised before the three attempts below, all of
    // which would fail on it and report the failure as the argument's.
    if let ExprKind::Lambda { parameters, body } = &expr.kind {
        return Ok(Arg {
            // C# has no type for a lambda until it has a target, and CS1503's own wording
            // for one is "lambda expression". Naming it that keeps the refusal readable
            // where a lambda reaches a parameter that does not take a delegate.
            type_name: "lambda expression".to_string(),
            assignable_to: Vec::new(),
            ty: None,
            value: Carried::Lambda(LambdaArg {
                parameters: parameters.iter().map(|p| p.name.clone()).collect(),
                body: (**body).clone(),
            }),
            constant: false,
            declared: Declared::Unasked,
        });
    }

    // Inside a lambda body, an argument that names one of its parameters is the scope's
    // before it is the frame's: the frame has never heard of `p`.
    if let Some(scoped) = scoped_argument(expr, source, frame, modules) {
        return scoped;
    }

    // A chain, exactly as Phase 1 walks one: a live value, which keeps a reference
    // argument a reference rather than a rendering of one.
    if let Ok(value) = super::evaluate_chain_public(expr, text, frame, modules) {
        return argument_of_value(value, constant, frame, modules);
    }
    // A call, an index that is an expression, then a primitive expression.
    //
    // **A live result stays live.** This walk used to hand its result through
    // `evaluate_as_value`, which reads a live value as the C# primitive it holds -- and for a
    // string that is its *text*, rebuilt as a string of this evaluation's own. So
    // `dictsi[str[2 + 2]]` passed the indexer a copy of `"four"` where `dictsi[str[4]]`
    // passed the program's own string, and the indexer's hashing was refused for the copy
    // ("taking the address of a field of a string this evaluation built") about a string
    // the program does hold (2026-10-19). The two spellings are one read; the operator in
    // the index is the only reason they take different walks.
    // A value type's primitive is still handed on as the computed value it always was: an
    // `int` has no identity to lose, and conversions to the parameter are the computed
    // path's.
    if let Some(chain) = chain_of(expr) {
        return argument_of_carried(walk_chain(chain, source, frame, modules)?, frame, modules);
    }
    let mut leaves = super::DebuggeeLeaves { text: source, frame, modules };
    match fold::fold(expr, &mut leaves) {
        // A `T?` the lifted rules computed (`(long?)someInt`, `someInt + 1`): typed `T?`, so
        // overload resolution sees a `T?` and not its `T` -- it reaches a `U?` parameter only
        // (`conversion`), as the `Nullable<U>` `to_stack` makes (2026-10-26).
        Ok(operand) if operand.lifted => Ok(typed_arg(nullable_carried(&operand), modules)),
        Ok(operand) => Ok(computed_argument(operand.value, operand.constant, modules)),
        Err(fold::FoldError::Prim(e)) => Err(e.into()),
        Err(fold::FoldError::Leaf(m)) => Err(Error::Message(m)),
        Err(fold::FoldError::Thrown(t)) => Err(Error::Thrown(t)),
        // An operator over a program type is a call, and its result an argument like any.
        Err(fold::FoldError::NotPrimitive) => match user_operator(expr, source, frame, modules) {
            Some(result) => argument_of_carried(result?, frame, modules),
            None => Err(Error::Unsupported(String::new())),
        },
    }
}

/// What a chain continues from when its root is an expression the fold computed
/// ([`Root::Folded`]): a `T?` as the `Nullable<T>` copy it is ([`lifted_copy`]), a null
/// `string` as a typed null, anything else as the computed value.
fn folded_carried(operand: &primitive::Operand, frame: &FrameInfo, modules: &Modules) -> Result<Carried> {
    if operand.lifted {
        let value = (!operand.is_null()).then(|| operand.value.clone());
        return Ok(Carried::Copy(lifted_copy(value, &operand.type_name(), frame, modules)?));
    }
    Ok(match (&operand.value, operand.null_of) {
        (CsValue::Null, Some(ty)) => Carried::Typed { value: None, type_name: ty.name().to_string() },
        (value, _) => Carried::Computed(value.clone()),
    })
}

/// A `T?` the evaluation computed (`someInt + 1`, `(int?)5`), as the `System.Nullable<T>`
/// struct copy a call returning one hands back (`values::StructCopy`, `nullable`): built in an
/// interpretation of its own (`DebuggeeMemory::nullable_value`), nothing made in the program,
/// so that a member of it is `Nullable<T>`'s own -- `HasValue` and `Value` from its fields
/// (`getter::copy_member`), a method interpreted against the copy (2026-10-31).
pub(super) fn lifted_copy(value: Option<CsValue>, type_name: &str, frame: &FrameInfo, modules: &Modules) -> Result<values::StructCopy> {
    let lead = || format!("a computed '{type_name}' is not evaluated: ");
    let ty = inferred_type_of(type_name, modules).ok_or_else(|| Error::Unsupported(format!("{}the type '{type_name}' is not loaded", lead())))?;
    let mut memory = DebuggeeMemory::new(modules, Some(&frame.frame));
    let held = match value {
        None => None,
        Some(CsValue::Decimal(d)) => Some(memory.decimal_value(&d).map_err(|e| Error::Unsupported(format!("{}{e}", lead())))?),
        Some(other) => Some(cs_value_to_stack(&other).ok_or_else(|| Error::Unsupported(format!("{}its value is not put on the interpreter's stack", lead())))?),
    };
    let built = memory.nullable_value(&ty, held).map_err(|e| Error::Unsupported(format!("{}{e}", lead())))?;
    memory
        .struct_copy(&built)
        .map_err(|e| Error::Unsupported(format!("{}{e}", lead())))?
        .ok_or_else(|| Error::State("a Nullable<T> built as a struct is not one".into()))
}

/// A lifted operand as the `T?` it is: its value, or none, under the `T?` name.
fn nullable_carried(operand: &primitive::Operand) -> Carried {
    Carried::Typed { value: (!operand.is_null()).then(|| operand.value.clone()), type_name: operand.type_name() }
}

/// What a walk or a call handed back, as an argument.
fn argument_of_carried(carried: Carried, frame: &FrameInfo, modules: &Modules) -> Result<Arg> {
    match carried {
        Carried::Live(value) => match super::primitive_of(&value, modules, frame) {
            Some(CsValue::String(_)) | None => argument_of_value(value, false, frame, modules),
            Some(cs) => Ok(computed_argument(cs, false, modules)),
        },
        Carried::Computed(value) => Ok(computed_argument(value, false, modules)),
        Carried::Void => Err(Error::Message("an expression that returns no value cannot be an operand".to_string())),
        Carried::Lambda(_) => Err(Error::Message(LAMBDA_IS_NOT_A_VALUE.to_string())),
        Carried::Copy(copy) => Ok(copy_arg(copy, modules)),
        typed @ Carried::Typed { .. } => Ok(typed_arg(typed, modules)),
        // Never reaches here: a chain refuses at its end when it ends at a built object.
        Carried::Built { lead, type_name, .. } => Err(built_refusal(&lead, &type_name)),
    }
}

/// A null-conditional answer as an argument or an operand, typed as C# types it: `int?`
/// reaches an `int?` parameter and not an `int` one, a null `conditional_access1` reaches
/// what that class converts to. It stays `Typed`, so nothing reads a lifted `int?` as the
/// `int` it holds -- the operator rules hand it back (`operand_type`), and an array index
/// refuses it with CS0266.
fn typed_arg(typed: Carried, modules: &Modules) -> Arg {
    let Carried::Typed { type_name, .. } = &typed else { unreachable!("typed_arg takes a Typed") };
    let type_name = type_name.clone();
    let ty = if type_name.ends_with('?') { None } else { named_type_of(&type_name, modules) };
    let mut assignable_to: Vec<String> = Vec::new();
    if let Some(t) = &ty {
        for (level, _, module_idx, td) in values::hierarchy(t, modules).unwrap_or_default() {
            if let Ok(name) = types::type_name(&level, modules) {
                assignable_to.push(name);
            }
            assignable_to.extend(interface_names(&level, module_idx, td, modules));
        }
        if is_reference(t) {
            assignable_to.push("object".to_string());
        }
    }
    // A `T?` reaches what `T` boxes to, never `T` (§10.2.9; 2026-10-31, it reached nothing and
    // `object.Equals(someInt + 1, 8)` was refused): the box is made at the call (`to_stack_boxed`).
    if let Some(inner) = type_name.strip_suffix('?').filter(|i| cs_type(i).is_some_and(|t| !matches!(t, CsType::String | CsType::Null))) {
        if let Some(t) = named_type_of(inner, modules) {
            assignable_to = boxing_targets(&t, modules).into_iter().filter(|n| cs_type(n).is_none() && n != inner).collect();
        }
    }
    Arg { type_name, assignable_to, ty, value: typed, constant: false, declared: Declared::Unasked }
}

/// An argument that names a parameter of a lambda whose body is being evaluated
/// ([`super::LambdaScope`], 2026-09-28): `p.Home.City` in `p.Name.StartsWith(p.Home.City)`,
/// `p.Age - 1` in `p.IsOlderThan(p.Age - 1)`. `None` when no lambda is being evaluated or
/// the argument names none of its parameters, and the frame answers as it always has.
///
/// Three shapes, tried in the order that keeps the most: the parameter itself, then a chain
/// rooted at it -- both hand back the live value where there is one, so a reference argument
/// stays a reference and overload resolution sees its real type -- and only then the fold,
/// for an operator over it, which computes a primitive.
fn scoped_argument(expr: &Expr, source: &str, frame: &FrameInfo, modules: &Modules) -> Option<Result<Arg>> {
    let visible = super::LambdaScope::visible(source);
    let names: Vec<&str> = visible.iter().map(|a| a.name.as_str()).collect();
    super::mentions(expr, &names)?;
    let text = expr.span.slice(source).unwrap_or_default();
    let root = super::chain_root(expr).and_then(|root| visible.iter().find(|a| a.name == root));
    if let Some(arg) = root {
        if let ExprKind::Ident { type_args, .. } = &expr.kind {
            if type_args.is_empty() {
                return Some(match (&arg.live, &arg.value) {
                    (Some(live), _) => argument_of_value(live.clone(), false, frame, modules),
                    // A `T?` parameter is passed on as the `T?` it is, never as its `T`
                    // (2026-10-26): `Nullable.Equals(m, 8)`.
                    (None, Some(value)) if arg.type_name.ends_with('?') => Ok(typed_arg(
                        Carried::Typed {
                            value: (*value != CsValue::Null).then(|| value.clone()),
                            type_name: arg.type_name.clone(),
                        },
                        modules,
                    )),
                    (None, Some(value)) => Ok(computed_argument(value.clone(), false, modules)),
                    // A struct copy (2026-10-26) is passed on as the copy it is, as a struct a
                    // call computed is: `d > dates[0]`'s operator, `s.Dot(s)`'s argument.
                    (None, None) if arg.copy.is_some() => Ok(copy_arg(arg.copy.clone().expect("checked just above"), modules)),
                    (None, None) => Err(Error::Message(format!(
                        "'{}' is this lambda's parameter and holds a '{}' the evaluation has neither as a C# primitive nor as a value in the program, so it is not passed on",
                        arg.name, arg.type_name
                    ))),
                });
            }
        }
        // Members and literal indexes only: the member walk from the bound value, as
        // `LambdaLeaves` walks one, but kept live rather than read as a primitive.
        if let (Some(live), Ok(_)) = (&arg.live, super::phase1_chain(expr, source)) {
            return Some(match super::evaluate_chain_from(live, expr, source, frame, modules) {
                Ok(value) => argument_of_value(value, false, frame, modules),
                Err(Error::Synthetic { value, type_name }) => match super::parse_primitive(&value, &type_name) {
                    Some(cs) => Ok(computed_argument(cs, false, modules)),
                    None => Err(Error::Synthetic { value, type_name }),
                },
                Err(e) => Err(e),
            });
        }
        if let Some(chain) = chain_of(expr) {
            if rooted_at(&chain, &arg.name) {
                let start = match (&arg.live, &arg.value, &arg.copy) {
                    (Some(live), _, _) => Carried::Live(live.clone()),
                    // A `T?` parameter's chain is `Nullable<T>`'s, from its copy (2026-10-31).
                    (None, Some(_), Some(copy)) if copy.nullable => Carried::Copy(copy.clone()),
                    (None, Some(value), _) => Carried::Computed(value.clone()),
                    (None, None, Some(copy)) => Carried::Copy(copy.clone()),
                    (None, None, None) => return None,
                };
                return Some(match continue_chain(start, chain.links, None, source, frame, modules) {
                    Ok(Carried::Live(value)) => argument_of_value(value, false, frame, modules),
                    Ok(Carried::Computed(value)) => Ok(computed_argument(value, false, modules)),
                    Ok(Carried::Void) => Err(Error::Message(format!(
                        "'{text}' returns no value, so it cannot be an argument"
                    ))),
                    Ok(Carried::Lambda(_)) => Err(Error::Message(LAMBDA_IS_NOT_A_VALUE.to_string())),
                    Ok(Carried::Copy(copy)) => Ok(copy_arg(copy, modules)),
                    Ok(typed @ Carried::Typed { .. }) => Ok(typed_arg(typed, modules)),
                    Ok(Carried::Built { lead, type_name, .. }) => Err(built_refusal(&lead, &type_name)),
                    Err(e) => Err(e),
                });
            }
        }
    }
    Some(
        super::fold_under_scope(expr, source, &visible, frame, modules).map(|operand| match operand.lifted {
            // `m + 1` over a `T?` parameter: the `T?` it is, as a lifted operand at the frame is.
            true => typed_arg(nullable_carried(&operand), modules),
            false => computed_argument(operand.value, operand.constant, modules),
        }),
    )
}

/// A live value as an argument: its described type, its bases, and its exact type.
fn argument_of_value(value: ComPtr<ICorDebugValue>, constant: bool, frame: &FrameInfo, modules: &Modules) -> Result<Arg> {
    let peeled = values::peel(&value).ok().filter(|p| !p.is_null);
    // The type's own name. An object of a class or an array is named by its type alone;
    // describing it would count its rows and render its presentation (a `ToString()`, a
    // `[DebuggerDisplay]`, whose `Type =` names no type a binder can use) only to read the
    // name back: 9% of an evaluation's instructions on an ASP.NET controller stop
    // (callgrind, 2026-11-02). Anything else is named as `describe` names it (a `T?`, a
    // primitive, a null by its declaration).
    let object = peeled.as_ref().is_some_and(|p| {
        values::effective_element_type(p, modules).is_ok_and(|et| matches!(et, ELEMENT_TYPE_CLASS | ELEMENT_TYPE_OBJECT | ELEMENT_TYPE_SZARRAY | ELEMENT_TYPE_ARRAY))
    });
    let type_name = match &peeled {
        Some(p) if object => types::type_name(&p.ty, modules)?,
        _ => values::describe(&value, modules, Some(&frame.frame))?.type_name,
    };
    let ty = peeled.map(|p| p.ty);
    // A value type the program holds reaches what it boxes to (§10.2.9); a reference what
    // its class and interfaces are.
    let assignable = match &ty {
        Some(t) if !is_reference(t) => boxing_targets(t, modules),
        _ => base_type_names(&value, modules),
    };
    Ok(Arg { type_name, assignable_to: assignable, ty, value: Carried::Live(value), constant, declared: Declared::Unasked })
}

/// A computed value as an argument. Its type for inference is the framework type its C#
/// name denotes, looked up rather than built: `test2(10)` infers `int`, and `int` is
/// `System.Int32` in whichever module holds it.
fn computed_argument(value: CsValue, constant: bool, modules: &Modules) -> Arg {
    let name = value.ty().name();
    let ty = instantiate::framework_name(name).and_then(|full| instantiate::named_type(full, modules).ok());
    // A number, a `bool`, a `char`, a `decimal`: a value type, which reaches `object`,
    // `System.ValueType` and every interface its framework struct implements by boxing
    // (§10.2.9) -- `Probes.Id<object>(7)` was a false CS1503 until 2026-10-25.
    // A string the evaluation holds is a `System.String`: it reaches `object` and the
    // interfaces `string` implements by a reference conversion, as a string the program holds
    // does (2026-11-13: `Wide("s")` for `Wide(object)` was a false CS1503, and a string was no
    // element of a `params object[]`).
    let assignable_to = match (&value, &ty) {
        (CsValue::String(_), Some(t)) => base_type_names_of_type(t, modules),
        (CsValue::Null | CsValue::String(_), _) | (_, None) => Vec::new(),
        (_, Some(t)) => boxing_targets(t, modules),
    };
    Arg { type_name: name.to_string(), assignable_to, ty, value: Carried::Computed(value), constant, declared: Declared::Unasked }
}

/// What a value of the value type `ty` converts to by a boxing conversion (C# §10.2.9): the
/// interfaces it implements, `System.ValueType`, and `object` -- with its own name first, as
/// [`base_type_names`] lists a type. A primitive is asked as its framework struct
/// (`System.Int32`'s interfaces), which is where they are declared. `System.Enum` is not
/// listed for an enum: the hierarchy walk does not see it (`is_instance_of` says the same).
fn boxing_targets(ty: &ComPtr<ICorDebugType>, modules: &Modules) -> Vec<String> {
    // A `T?` boxes to what `T` boxes to (§10.2.9: "from a nullable value type to any reference
    // type to which there is a boxing conversion from its underlying type"), and never to `T`
    // itself, which is an unboxing's business (2026-10-31; it listed only `Nullable<T>`'s own).
    if let Some(underlying) = nullable_underlying(ty, modules) {
        let own = types::type_name(&underlying, modules).ok();
        return boxing_targets(&underlying, modules).into_iter().filter(|n| Some(n) != own.as_ref() && cs_type(n).is_none()).collect();
    }
    let classed = class_type(ty, modules).unwrap_or_else(|_| ty.clone());
    let mut out = type_names_of(&classed, modules);
    out.push("System.ValueType".to_string());
    out.push("object".to_string());
    out
}

/// `T` for a `System.Nullable<T>`, and `None` for any other type.
pub(super) fn nullable_underlying(ty: &ComPtr<ICorDebugType>, modules: &Modules) -> Option<ComPtr<ICorDebugType>> {
    let class = com_get!(ty, GetClass => ICorDebugClass).ok()?;
    let (module, td) = modules.for_class(&class).ok()?;
    if module.metadata.type_def_full_name(td).ok()? != "System.Nullable`1" {
        return None;
    }
    types::type_parameters(ty).ok()?.into_iter().next()
}

/// What a `T?` of a C# primitive `T` holds, wherever the evaluation has one: a lifted value
/// (`someInt + 1`, `(long?)someInt`, a lambda's `m`), a `Nullable<T>` the program holds
/// (`someInt`), a `Nullable<T>` copy a call returned (`maybes.Take(3).Sum()`) -- `Some(None)`
/// for no value. `None` where the value is no such `T?`.
fn nullable_held(value: &Carried, modules: &Modules) -> Option<Option<CsValue>> {
    match value {
        Carried::Typed { value, type_name } => {
            let inner = cs_type(type_name.strip_suffix('?')?).filter(|t| !matches!(t, CsType::String | CsType::Null))?;
            match value {
                None => Some(None),
                Some(v) if v.ty() == inner => Some(Some(v.clone())),
                Some(_) => None,
            }
        }
        Carried::Live(v) => {
            let peeled = values::peel(v).ok()?;
            nullable_underlying(&peeled.ty, modules)?;
            let described = values::describe(v, modules, None).ok()?;
            let inner = cs_type(described.type_name.strip_suffix('?')?).filter(|t| !matches!(t, CsType::String | CsType::Null))?;
            if described.value == "null" {
                return Some(None);
            }
            super::parse_primitive(&described.value, inner.name()).map(Some)
        }
        Carried::Copy(copy) if copy.nullable => nullable_copy_value(copy),
        _ => None,
    }
}

/// [`nullable_held`] for a `Nullable<T>` struct copy: its `value` field, read as the C#
/// primitive it is, or none.
pub(super) fn nullable_copy_value(copy: &values::StructCopy) -> Option<Option<CsValue>> {
    if !copy.nullable {
        return None;
    }
    if copy.display.as_deref() == Some("null") {
        return Some(None);
    }
    match copy.field("value") {
        Err(Error::Synthetic { value, type_name }) => {
            let inner = cs_type(&type_name).filter(|t| !matches!(t, CsType::String | CsType::Null))?;
            super::parse_primitive(&value, inner.name()).map(Some)
        }
        _ => None,
    }
}

/// The value type an argument is boxed at to reach `param`, or `None` where it reaches it
/// without a box (§10.2.9). A primitive -- computed, or a live one the program holds -- is
/// boxed for any parameter that is not a C# primitive, since its conversion to one was a
/// boxing one; a struct (a live one, or a copy) only for `object` and `System.ValueType`,
/// the two its conversion did not reach before 2026-10-25. A struct reaching an *interface*
/// keeps the path it always had: handed on as the struct, which the interpreter boxes at a
/// `callvirt` and a call made in the program boxes by step 5's rule -- the open question 3
/// in `NEXT.md` is about exactly that box, and this does not widen it.
fn boxing_for(arg: &Arg, param: &str, modules: &Modules) -> Option<ComPtr<ICorDebugType>> {
    // A value a cast boxed (`(object)5`) is a box wherever it goes, `object` included.
    if let Carried::Typed { value: Some(v), type_name } = &arg.value {
        if !type_name.ends_with('?') && cs_type(param).is_none() && !matches!(v, CsValue::String(_)) {
            return named_type_of(v.ty().name(), modules);
        }
    }
    if arg.type_name == param || cs_type(param).is_some() || matches!(arg.value, Carried::Lambda(_)) {
        return None;
    }
    let struct_target = matches!(param, "object" | "System.ValueType");
    match &arg.value {
        Carried::Computed(CsValue::Null | CsValue::String(_)) => None,
        Carried::Computed(_) => arg.ty.clone(),
        Carried::Live(value) => {
            let peeled = values::peel(value).ok()?;
            if peeled.is_null || is_reference(&peeled.ty) {
                return None;
            }
            let mut et = 0u32;
            com_call!(peeled.ty, GetType, &mut et).ok()?;
            if et == ELEMENT_TYPE_VALUETYPE {
                return struct_target.then(|| peeled.ty.clone());
            }
            class_type(&peeled.ty, modules).ok()
        }
        Carried::Copy(copy) => struct_target.then(|| copy.ty.clone()),
        _ => None,
    }
}

/// [`to_stack`], then the box a boxing conversion makes ([`boxing_for`]), in the
/// interpretation the call runs in: the box is the interpreter's, as every box it makes is,
/// and nothing is made in the program. A call made in the program that is handed it refuses
/// it as an object the evaluation built (`EVALUATOR.md` section 8 question 8).
fn to_stack_boxed(
    arg: Arg,
    param: &str,
    memory: &mut DebuggeeMemory<'_>,
    interpreter: &mut cil::Interpreter,
    lead: &str,
    source: &str,
    modules: &Modules,
) -> Result<cil::Value> {
    // A `T?` reaching a reference type (`object`, `System.ValueType`, an interface `T`
    // implements) is a boxing conversion, and C# boxes what it holds (§10.2.9, ECMA-335
    // III.4.1 `box` of a `Nullable<T>`): a null reference where it has no value, else a box of
    // its `T` -- never a box of the `Nullable<T>` struct, which until 2026-10-31 made
    // `object.Equals(noneInt, null)` false. The box is the interpreter's, as every box it makes.
    if cs_type(param).is_none() && !param.ends_with('?') {
        if let Some(held) = nullable_held(&arg.value, modules) {
            let Some(v) = held else { return Ok(cil::Value::Obj(cil::Ref::NULL)) };
            let ty = named_type_of(v.ty().name(), modules).ok_or_else(|| Error::Unsupported(format!("{lead}the type '{}' is not loaded", v.ty().name())))?;
            let stack = match &v {
                CsValue::Decimal(d) => memory.decimal_value(d).map_err(|e| Error::Unsupported(format!("{lead}{e}")))?,
                other => cs_value_to_stack(other).ok_or_else(|| Error::Unsupported(format!("{lead}a '{}' is not put on the interpreter's stack", other.ty().name())))?,
            };
            let ty = memory.type_id(&ty);
            return interpreter.build_box(ty, stack).ok_or_else(|| Error::Message(format!("{lead}the evaluation ran out of heap")));
        }
    }
    let boxing = boxing_for(&arg, param, modules);
    let value = to_stack(arg, param, memory, lead, source)?;
    let Some(ty) = boxing else { return Ok(value) };
    let ty = memory.type_id(&ty);
    interpreter.build_box(ty, value).ok_or_else(|| Error::Message(format!("{lead}the evaluation ran out of heap")))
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
    base_type_names_of_type(&peeled.ty, modules)
}

/// [`base_type_names`] for a type in hand rather than a value: an object the interpretation
/// built has a type and no `ICorDebugValue` ([`Carried::Built`]).
fn base_type_names_of_type(ty: &ComPtr<ICorDebugType>, modules: &Modules) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // An array's bases and interfaces are the runtime's, not metadata's. `hierarchy`
    // walks `extends` from a class and an array type has no class, so without this a
    // `string[]` was assignable to nothing at all and `words.Max(w => w.Length)` --
    // declared on `IEnumerable<TSource>` -- had no applicable overload. A vector carries
    // `IList<T>` and its four relatives (`memory::SZ_ARRAY_INTERFACES`, ECMA-335
    // I.8.7.1), and every array's class chain is `System.Array`'s, which is where the
    // non-generic `IList`, `ICollection` and `IEnumerable` are declared. `IList<U>` for a
    // base `U` of the element -- array covariance -- is not modelled; the effect is a
    // refusal (no applicable overload), never a wrong pick.
    let mut walked = ty.clone();
    if let Some(element) = super::memory::sz_array_element(ty) {
        if let Ok(element_name) = types::type_name(&element, modules) {
            out.extend(super::memory::sz_array_interface_names(&element_name));
        }
    }
    if super::memory::is_array(ty) {
        if let Ok(array) = instantiate::named_type("System.Array", modules) {
            walked = array;
        }
    }
    let Ok(chain) = values::hierarchy(&walked, modules) else { return out };
    for (t, _, module_idx, td) in &chain {
        if let Ok(name) = types::type_name(t, modules) {
            out.push(name);
        }
        // **And the interfaces, with their arguments.** Without these a `List<int>` is not
        // assignable to `IEnumerable<int>`, and every LINQ operator is declared on
        // `IEnumerable<TSource>` -- `nums.Sum()` refuses with "the best extension method
        // overload requires a receiver of type 'IEnumerable<int>'" while holding one.
        // Rendering happens under the *class's own* type arguments, which is what turns
        // `List<T>`'s `IEnumerable<!0>` row into `IEnumerable<int>`.
        out.extend(interface_names(t, *module_idx, *td, modules));
    }
    // **And `object`, for a reference.** `hierarchy` stops short of `System.Object` (it
    // exists to list fields, and `object` declares none), so without this a `Person` did
    // not reach `ReferenceEquals(object, object)` and the comment in `conversion` promising
    // that `object` takes any reference was not true. A value type reaches `object` only by
    // boxing, which is not listed here: [`boxing_targets`] lists it for a value type, and the
    // box is made in the call's interpretation ([`to_stack_boxed`]).
    // **Array covariance** (§10.2.8, 2026-11-13): a `string[]` is an `object[]` -- an array of
    // any type its element converts to by reference -- which is what makes a `string[]`
    // handed to `params object[]` the *normal* form, the array itself, and not one element of
    // an expanded one. Reference elements only: an `int[]` is no `object[]`. Listed after
    // everything else, so inference still reads the array's own type and interfaces first.
    if let Some(element) = super::memory::sz_array_element(ty).filter(is_reference) {
        let own = types::type_name(&element, modules).ok();
        for base in base_type_names_of_type(&element, modules) {
            if Some(&base) != own.as_ref() {
                out.push(format!("{base}[]"));
            }
        }
    }
    if is_reference(ty) {
        out.push("object".to_string());
    }
    out.dedup();
    out
}

/// A value type's own name and the interfaces it declares, as [`base_type_names`] lists
/// them for a struct the program holds: what a struct copy is assignable to.
fn type_names_of(ty: &ComPtr<ICorDebugType>, modules: &Modules) -> Vec<String> {
    let mut out = Vec::new();
    for (t, _, module_idx, td) in values::hierarchy(ty, modules).unwrap_or_default() {
        if let Ok(name) = types::type_name(&t, modules) {
            out.push(name);
        }
        out.extend(interface_names(&t, module_idx, td, modules));
    }
    out.dedup();
    out
}

/// Whether a value of this type is a reference: a class, a string, an array, `object`.
fn is_reference(ty: &ComPtr<ICorDebugType>) -> bool {
    let mut et = 0u32;
    if com_call!(ty, GetType, &mut et).is_err() {
        return false;
    }
    matches!(et, ELEMENT_TYPE_CLASS | ELEMENT_TYPE_STRING | ELEMENT_TYPE_SZARRAY | ELEMENT_TYPE_ARRAY | ELEMENT_TYPE_OBJECT)
}

/// The interfaces a type declares, rendered with the type's own arguments substituted in.
///
/// **One level, deliberately.** C# emits an `InterfaceImpl` row for every interface in the
/// closure on a BCL collection -- `List<T>` carries `IList<T>`, `ICollection<T>`,
/// `IEnumerable<T>`, `IReadOnlyList<T>` and the non-generic four -- so the answer is
/// complete where it matters. A user type that implements only a *derived* interface and
/// reaches `IEnumerable<T>` through it is not covered, and the effect is a refusal (no
/// applicable overload), never a wrong pick.
fn interface_names(
    ty: &ComPtr<ICorDebugType>,
    module_idx: usize,
    td: u32,
    modules: &Modules,
) -> Vec<String> {
    let Some(module) = modules.get(module_idx) else { return Vec::new() };
    let Ok(arguments) = types::type_parameters(ty) else { return Vec::new() };
    let argument_names: Vec<String> = arguments
        .iter()
        .map(|a| types::type_name(a, modules).unwrap_or_default())
        .collect();
    let Ok(rows) = module.metadata.enum_interface_impls(td) else { return Vec::new() };
    let mut out = Vec::new();
    for ii in rows {
        let Ok((_, token)) = module.metadata.interface_impl_props(ii) else { continue };
        let name = match token >> 24 {
            0x02 => module.metadata.type_def_full_name(token).ok(),
            0x01 => module.metadata.type_ref_full_name(token).ok(),
            // A generic interface is always a TypeSpec, because its arguments have to live
            // somewhere; rendering the blob under the class's arguments is what substitutes
            // them.
            0x1b => module
                .metadata
                .type_spec_sig(token)
                .ok()
                .map(|blob| types::type_name_from_sig(&module.metadata, &blob, &argument_names, &[])),
            _ => None,
        };
        if let Some(name) = name {
            out.push(name);
        }
    }
    out
}

// =========================================================================================
// User-defined operators
// =========================================================================================

/// An operator a program's own type can overload, as C# reads it and as metadata names it.
#[derive(Clone, Copy)]
enum Overloadable {
    Unary(csharp_expr::ast::UnaryOp),
    Binary(csharp_expr::ast::BinaryOp),
}

/// The operator's metadata name (C# §15.10, ECMA-335 II.10.3.2), its operator, and its
/// operands; `None` for anything else. `&&` and `||` are not here: a user type takes part in
/// them only through `operator true`/`operator false` and `&`/`|` (§12.14.3), which is its
/// own rule and not built. `++` and `--` write, and a watch does not.
fn overloadable(expr: &Expr) -> Option<(&'static str, Overloadable, Vec<&Expr>)> {
    use csharp_expr::ast::{BinaryOp as B, UnaryOp as U};
    match &expr.kind {
        ExprKind::Paren(inner) => overloadable(inner),
        ExprKind::Unary { op, operand } => {
            let name = match op {
                U::Plus => "op_UnaryPlus",
                U::Minus => "op_UnaryNegation",
                U::Not => "op_LogicalNot",
                U::Complement => "op_OnesComplement",
                U::PreIncrement | U::PreDecrement | U::PostIncrement | U::PostDecrement => return None,
            };
            Some((name, Overloadable::Unary(*op), vec![&**operand]))
        }
        ExprKind::Binary { op, left, right } => {
            let name = match op {
                B::Add => "op_Addition",
                B::Subtract => "op_Subtraction",
                B::Multiply => "op_Multiply",
                B::Divide => "op_Division",
                B::Remainder => "op_Modulus",
                B::And => "op_BitwiseAnd",
                B::Or => "op_BitwiseOr",
                B::Xor => "op_ExclusiveOr",
                B::ShiftLeft => "op_LeftShift",
                B::ShiftRight => "op_RightShift",
                B::Equal => "op_Equality",
                B::NotEqual => "op_Inequality",
                B::Less => "op_LessThan",
                B::Greater => "op_GreaterThan",
                B::LessOrEqual => "op_LessThanOrEqual",
                B::GreaterOrEqual => "op_GreaterThanOrEqual",
                B::LogicalAnd | B::LogicalOr => return None,
            };
            Some((name, Overloadable::Binary(*op), vec![&**left, &**right]))
        }
        _ => None,
    }
}

impl Overloadable {
    fn text(self) -> &'static str {
        match self {
            Overloadable::Unary(op) => op.text(),
            Overloadable::Binary(op) => op.text(),
        }
    }

    /// C#'s own refusal when nothing applies: CS0023 for one operand, CS0019 for two.
    fn none_applies(self, args: &[Arg]) -> Error {
        Error::Message(match (self, args) {
            (Overloadable::Unary(_), [a]) => format!("Operator '{}' cannot be applied to operand of type '{}'", self.text(), a.type_name),
            (_, [a, b]) => format!("Operator '{}' cannot be applied to operands of type '{}' and '{}'", self.text(), a.type_name, b.type_name),
            _ => format!("Operator '{}' cannot be applied to these operands", self.text()),
        })
    }

    /// CS0035 for one operand, CS0034 for two.
    fn ambiguous(self, args: &[Arg]) -> Error {
        Error::Message(match args {
            [a] => format!("Operator '{}' is ambiguous on an operand of type '{}'", self.text(), a.type_name),
            [a, b] => format!("Operator '{}' is ambiguous on operands of type '{}' and '{}'", self.text(), a.type_name, b.type_name),
            _ => format!("Operator '{}' is ambiguous", self.text()),
        })
    }
}

/// How an operand reaches an operator's parameter. C# applies user-defined implicit
/// conversions here (§12.6.4.2 with §10.2), so `testClass ^ 2` is `op_ExclusiveOr(T, T)`
/// with `2` converted by `T`'s `implicit operator T(int)`; a method call's binder does not,
/// because nothing in the corpus needs it there and adding it would move every overload set.
enum OpConversion {
    Identity,
    Standard,
    User(super::conversion::Operator),
}

/// Where an operand stands for operator resolution: a C# primitive (`decimal` included), or
/// a class or struct of the program's own whose operators are asked. `None` for everything
/// whose rules this does not model -- a string (concatenation), `null`, an enum, a delegate,
/// a `Nullable<T>` (lifting), `object` -- and the expression is handed back as before.
fn operand_type(arg: &Arg, modules: &Modules) -> Option<Option<ComPtr<ICorDebugType>>> {
    match &arg.value {
        Carried::Computed(CsValue::Null | CsValue::String(_)) => return None,
        Carried::Computed(_) => return Some(None),
        // A struct copy the evaluation holds is its struct, as for a call's argument.
        Carried::Live(_) | Carried::Copy(_) => {}
        _ => return None,
    }
    if let Some(ty) = cs_type(&arg.type_name) {
        return (ty != CsType::String).then_some(None);
    }
    let ty = arg.ty.clone()?;
    let mut et = 0u32;
    com_call!(ty, GetType, &mut et).ok()?;
    if et != ELEMENT_TYPE_CLASS && et != ELEMENT_TYPE_VALUETYPE {
        return None;
    }
    let class = com_get!(ty, GetClass => ICorDebugClass).ok()?;
    let (module, td) = modules.for_class(&class).ok()?;
    if values::is_enum(module, td).unwrap_or(true) {
        return None;
    }
    let full = module.metadata.type_def_full_name(td).ok()?;
    let excluded = ["System.Object", "System.String", "System.Nullable`1", "System.Delegate", "System.MulticastDelegate"];
    if excluded.contains(&full.as_str()) || arg.assignable_to.iter().any(|b| b == "System.Delegate" || b == "System.MulticastDelegate") {
        return None;
    }
    Some(Some(ty))
}

/// The user-defined implicit conversion C# §10.5.4 picks from `source` to `target`, from the
/// operators `D` declares (the source type and its bases, and the target type), as an
/// assignment's is picked (`eval::conversion`). `Err` is CS0457.
fn user_conversion(
    source: &super::conversion::SourceType,
    source_ty: Option<&ComPtr<ICorDebugType>>,
    target: &str,
    modules: &Modules,
) -> std::result::Result<Option<super::conversion::Operator>, String> {
    use super::conversion as udc;
    if !udc::user_type(&source.name) && !udc::user_type(target) {
        return Ok(None);
    }
    let mut declaring: Vec<(usize, u32)> = Vec::new();
    if let (true, Some(ty)) = (udc::user_type(&source.name), source_ty) {
        for (_, _, module_idx, td) in values::hierarchy(ty, modules).unwrap_or_default() {
            declaring.push((module_idx, td));
        }
    }
    if udc::user_type(target) {
        if let Some(ty) = named_type_of(target, modules) {
            if let Some((_, _, module_idx, td)) = values::hierarchy(&ty, modules).unwrap_or_default().into_iter().next() {
                if !declaring.contains(&(module_idx, td)) {
                    declaring.push((module_idx, td));
                }
            }
        }
    }
    let mut operators = Vec::new();
    for (module_idx, td) in declaring {
        let Some(module) = modules.get(module_idx) else { continue };
        operators.extend(udc::implicit_operators(module, td, modules).map_err(|e| e.to_string())?);
    }
    udc::choose(operators, source, target)
}

/// An operand as §10.5.4 describes a source: its type, its bases, and its value where it is
/// an `int` constant (§10.2.11).
fn source_of(arg: &Arg) -> super::conversion::SourceType {
    let constant = match (&arg.value, arg.constant) {
        (Carried::Computed(CsValue::Int(v)), true) => Some(i128::from(*v)),
        _ => None,
    };
    super::conversion::SourceType { name: arg.type_name.clone(), bases: arg.assignable_to.clone(), constant }
}

fn op_conversion(arg: &Arg, param: &str, modules: &Modules) -> std::result::Result<Option<OpConversion>, String> {
    match conversion(arg, param, None) {
        Some(Conversion::Identity) => return Ok(Some(OpConversion::Identity)),
        Some(Conversion::Implicit) => return Ok(Some(OpConversion::Standard)),
        None => {}
    }
    Ok(user_conversion(&source_of(arg), arg.ty.as_ref(), param, modules)?.map(OpConversion::User))
}

/// Whether an implicit conversion exists from one parameter type to another, standard or
/// user-defined: §12.6.4.7's better conversion target asks exactly that, both ways.
fn implicit_exists(from: &str, to: &str, modules: &Modules) -> bool {
    let ty = named_type_of(from, modules);
    let bases = match &ty {
        Some(t) if super::conversion::user_type(from) => {
            values::hierarchy(t, modules).unwrap_or_default().iter().filter_map(|(t, ..)| types::type_name(t, modules).ok()).collect()
        }
        _ => Vec::new(),
    };
    let source = super::conversion::SourceType { name: from.to_string(), bases, constant: None };
    super::conversion::standard(&source, to) || matches!(user_conversion(&source, ty.as_ref(), to, modules), Ok(Some(_)))
}

/// §12.6.4.3 for two applicable operators: `Less` when `a` is better. An operand that
/// exactly matches one parameter and not the other decides it (§12.6.4.5); otherwise the
/// better conversion target does (§12.6.4.7) -- the type that converts implicitly to the
/// other and not back.
fn better_operator(a: (&[String], &[OpConversion]), b: (&[String], &[OpConversion]), modules: &Modules) -> Ordering {
    let mut any_better = false;
    for i in 0..a.0.len() {
        let (exact_a, exact_b) = (matches!(a.1[i], OpConversion::Identity), matches!(b.1[i], OpConversion::Identity));
        if exact_a != exact_b {
            if exact_a {
                any_better = true;
                continue;
            }
            return Ordering::Greater;
        }
        let (pa, pb) = (&a.0[i], &b.0[i]);
        if pa == pb {
            continue;
        }
        let (a_to_b, b_to_a) = (implicit_exists(pa, pb, modules), implicit_exists(pb, pa, modules));
        if a_to_b && !b_to_a {
            any_better = true;
        } else if b_to_a && !a_to_b {
            return Ordering::Greater;
        }
    }
    if any_better {
        Ordering::Less
    } else {
        Ordering::Equal
    }
}

/// An operator expression over a value of the program's own class or struct, the way C#
/// §12.4.4–§12.4.6 binds one: the operators the operand types declare (each type's own, or
/// its nearest base's that apply), overload resolution among those that apply with
/// user-defined conversions counted, and when none applies, the predefined operator over
/// what the operands convert to. The operator, and any conversion an operand needs to reach
/// it, is interpreted like any other method the binder runs.
///
/// `None` where this is not that: not an overloadable operator, no operand of a program
/// type, or an operand whose rules are not modelled ([`operand_type`]); the caller keeps
/// the sentence it had. Reached only after the fold has handed the expression back, so a
/// primitive expression never comes here.
fn user_operator(tree: &Expr, source: &str, frame: &FrameInfo, modules: &Modules) -> Option<Result<Carried>> {
    if let Some((left, right)) = coalesce_operands(tree) {
        return coalesce(tree, left, right, source, frame, modules);
    }
    let (name, op, operands) = overloadable(tree)?;
    let quoted = tree.span.slice(source).unwrap_or(source);
    let lead = format!("'{quoted}' is not evaluated: ");
    let mut args = Vec::with_capacity(operands.len());
    for operand in &operands {
        match argument(operand, source, frame, modules) {
            Ok(arg) => args.push(arg),
            // Not something this evaluator can read: the whole expression keeps its sentence.
            Err(Error::Unsupported(m)) if m.is_empty() => return None,
            Err(e) => return Some(Err(e)),
        }
    }
    // An operand whose static type is `object` -- a cast's target, `(object)5` (2026-10-26).
    // `object` declares no operator and converts implicitly to no type an operator takes, so
    // only two predefined operators could apply: reference equality between two references
    // (or `null`), and string concatenation beside a `string`. Those keep the sentence they
    // had (neither is built over a cast); anything else is the compiler's CS0019 or CS0023 --
    // `((object)5) + 1` was the Phase 1 catch-all.
    if args.iter().any(|a| a.type_name == "object" && matches!(a.value, Carried::Typed { .. })) {
        use csharp_expr::ast::BinaryOp;
        let reference = |a: &Arg| match &a.value {
            Carried::Computed(CsValue::Null) | Carried::Typed { value: None, .. } => true,
            Carried::Computed(CsValue::String(_)) => true,
            Carried::Computed(_) => false,
            Carried::Typed { type_name, .. } => !type_name.ends_with('?') && cs_type(type_name).is_none_or(|t| t == CsType::String),
            _ => a.ty.as_ref().is_some_and(is_reference),
        };
        let applies = match op {
            Overloadable::Binary(BinaryOp::Equal | BinaryOp::NotEqual) => args.iter().all(reference),
            Overloadable::Binary(BinaryOp::Add) => args.iter().any(|a| a.type_name == "string"),
            _ => false,
        };
        return if applies { None } else { Some(Err(op.none_applies(&args))) };
    }
    // `x == null`, `x != null` with `x` a reference (2026-10-31): the `null` contributes no
    // operator of its own, so the candidates are the reference's type's (§12.4.5) -- a user
    // `operator ==` that applies is called with the null, as C# calls it -- and where none
    // applies, the predefined reference equality (§12.12.7), answered here.
    let null_compare = match op {
        Overloadable::Binary(csharp_expr::ast::BinaryOp::Equal | csharp_expr::ast::BinaryOp::NotEqual) => null_comparison(&args, modules),
        _ => None,
    };
    let mut user_types: Vec<ComPtr<ICorDebugType>> = Vec::new();
    for (i, arg) in args.iter().enumerate() {
        if let Some(references) = &null_compare {
            if let Some(ty) = references[i].ty.as_ref().filter(|t| declares_operators(t, modules)) {
                user_types.push(ty.clone());
            }
            continue;
        }
        if let Some(ty) = operand_type(arg, modules)? {
            user_types.push(ty);
        }
    }
    if user_types.is_empty() {
        if let Some(references) = &null_compare {
            return Some(Ok(reference_equality(op, references)));
        }
    }
    // Every operand a C# primitive, though the fold refused the expression: one of them is
    // itself an operator over a program type -- `(testClass + 1) * 2` -- which `argument`
    // made above, once. What is left is the predefined operator over primitives (2026-10-24).
    if user_types.is_empty() {
        return predefined(op, args, &lead, source, frame, modules);
    }

    // §12.4.6: each operand type's own operators that apply, else its base's, and so on up.
    let mut candidates: Vec<Candidate> = Vec::new();
    for ty in &user_types {
        let mut level = Some(ty.clone());
        while let Some(t) = level {
            let mut found = false;
            for candidate in declared_on(&t, name, modules).unwrap_or_default() {
                if !candidate.is_static || !candidate.special_name || candidate.method_arity != 0 || candidate.shape.len() != args.len() {
                    continue;
                }
                let applies = candidate.shape.iter().zip(&args).all(|(p, a)| matches!(op_conversion(a, p, modules), Ok(Some(_))));
                if applies {
                    found = true;
                    if !candidates.iter().any(|c| c.module_idx == candidate.module_idx && c.token == candidate.token) {
                        candidates.push(candidate);
                    }
                }
            }
            if found {
                break;
            }
            level = com_get!(t, GetBase => ICorDebugType).ok();
        }
    }
    if candidates.is_empty() {
        if let Some(references) = &null_compare {
            return Some(Ok(reference_equality(op, references)));
        }
        return predefined(op, args, &lead, source, frame, modules);
    }

    let mut conversions: Vec<Vec<OpConversion>> = Vec::with_capacity(candidates.len());
    for candidate in &candidates {
        let mut row = Vec::with_capacity(args.len());
        for (param, arg) in candidate.shape.iter().zip(&args) {
            match op_conversion(arg, param, modules) {
                Ok(Some(c)) => row.push(c),
                Ok(None) => return Some(Err(op.none_applies(&args))),
                Err(cs0457) => return Some(Err(Error::Message(cs0457))),
            }
        }
        conversions.push(row);
    }
    let best = (0..candidates.len()).find(|&i| {
        (0..candidates.len()).all(|j| {
            i == j || better_operator((&candidates[i].shape, &conversions[i]), (&candidates[j].shape, &conversions[j]), modules) == Ordering::Less
        })
    });
    let Some(best) = best else { return Some(Err(op.ambiguous(&args))) };
    let row = conversions.swap_remove(best);
    let candidate = &candidates[best];
    Some(run_operator(candidate, args, row, name, &lead, source, frame, modules))
}

/// An operand of `x == null` as reference equality sees it: whether it is null, and the type
/// whose operators are asked (none for the `null` literal, which has no type).
struct NullOperand {
    null: bool,
    ty: Option<ComPtr<ICorDebugType>>,
}

/// Both operands of `==`/`!=` as references, where at least one is null (2026-10-31): the
/// `null` literal, a typed null of a class (a call's, a `?.`'s), or a reference the program
/// holds -- null or not, read from its slot, so a boxed value is a reference too and a null
/// one keeps its slot's type. `None` for anything else -- a value type, a `T?`, two non-null
/// references (identity is not compared here) -- which keeps the path it had.
fn null_comparison(args: &[Arg], modules: &Modules) -> Option<Vec<NullOperand>> {
    let operand = |arg: &Arg| -> Option<NullOperand> {
        match &arg.value {
            Carried::Computed(CsValue::Null) => Some(NullOperand { null: true, ty: None }),
            Carried::Typed { value: None, type_name } if !type_name.ends_with('?') && cs_type(type_name).is_none() => {
                Some(NullOperand { null: true, ty: named_type_of(type_name, modules) })
            }
            Carried::Live(v) => {
                let et = values::element_type(v).ok()?;
                if !matches!(et, ELEMENT_TYPE_CLASS | ELEMENT_TYPE_OBJECT | ELEMENT_TYPE_SZARRAY | ELEMENT_TYPE_ARRAY) {
                    return None;
                }
                let peeled = values::peel(v).ok()?;
                // A box's operators are not asked: its static type is a reference type
                // (`object`, an interface), which declares none.
                let ty = is_reference(&peeled.ty).then_some(peeled.ty);
                Some(NullOperand { null: peeled.is_null, ty })
            }
            _ => None,
        }
    };
    let operands: Vec<NullOperand> = args.iter().map(operand).collect::<Option<_>>()?;
    operands.iter().any(|o| o.null).then_some(operands)
}

/// Whether `ty` is a class or struct of the program's own whose user-defined operators are
/// asked, by [`operand_type`]'s rule: not an enum, `object`, `string`, `Nullable<T>` or a
/// delegate.
fn declares_operators(ty: &ComPtr<ICorDebugType>, modules: &Modules) -> bool {
    let mut et = 0u32;
    if com_call!(ty, GetType, &mut et).is_err() || (et != ELEMENT_TYPE_CLASS && et != ELEMENT_TYPE_VALUETYPE) {
        return false;
    }
    let Ok(class) = com_get!(ty, GetClass => ICorDebugClass) else { return false };
    let Ok((module, td)) = modules.for_class(&class) else { return false };
    if values::is_enum(module, td).unwrap_or(true) {
        return false;
    }
    let Ok(full) = module.metadata.type_def_full_name(td) else { return false };
    let excluded = ["System.Object", "System.String", "System.Nullable`1", "System.Delegate", "System.MulticastDelegate"];
    !excluded.contains(&full.as_str()) && !base_type_names_of_type(ty, modules).iter().any(|b| b == "System.Delegate" || b == "System.MulticastDelegate")
}

/// C#'s predefined reference equality (§12.12.7) where one operand is null: equal exactly when
/// both are.
fn reference_equality(op: Overloadable, operands: &[NullOperand]) -> Carried {
    let equal = operands.iter().all(|o| o.null);
    let not = matches!(op, Overloadable::Binary(csharp_expr::ast::BinaryOp::NotEqual));
    Carried::Computed(CsValue::Bool(equal != not))
}

/// The chosen operator, run: each operand converted to its parameter -- by `op_Implicit` in
/// the same interpretation where C# would call one, so a `T` the conversion builds is the
/// interpreter's own and never escapes -- and the operator's body interpreted.
#[allow(clippy::too_many_arguments)]
fn run_operator(
    candidate: &Candidate,
    args: Vec<Arg>,
    conversions: Vec<OpConversion>,
    name: &str,
    lead: &str,
    source: &str,
    frame: &FrameInfo,
    modules: &Modules,
) -> Result<Carried> {
    let chosen = bind(candidate, &[], &args, name, None, modules).map_err(|why| Error::Message(format!("{lead}{why}")))?;
    let mut memory = DebuggeeMemory::new(modules, Some(&frame.frame)).with_frame_info(frame);
    let mut interpreter = cil::Interpreter::new(cil::Budget::default());
    let mut values_in = Vec::with_capacity(args.len());
    for ((arg, param), conversion) in args.into_iter().zip(&chosen.params).zip(conversions) {
        values_in.push(match conversion {
            OpConversion::User(operator) => {
                let converted = convert_in(&mut interpreter, &mut memory, &operator, arg, lead, source)?;
                standard_after(converted, &operator.to, param, lead)?
            }
            OpConversion::Identity | OpConversion::Standard => to_stack_boxed(arg, param, &mut memory, &mut interpreter, lead, source, modules)?,
        });
    }
    let instantiation = memory.instantiation(&candidate.class_args, &[]);
    let method = super::memory::method_id(candidate.module_idx, candidate.token);
    let outcome = interpreter.invoke(&mut memory, method, instantiation, values_in, false);
    match returned(outcome, &interpreter, &mut memory, &chosen, lead, modules)? {
        // An operator's result is the end of what this evaluates: nothing keeps it.
        Carried::Built { lead, type_name, .. } => Err(built_refusal(&lead, &type_name)),
        other => Ok(other),
    }
}

/// A user-defined conversion, interpreted: its one argument converted to the operator's
/// parameter as a call's would be, and the value it returns.
fn convert_in(
    interpreter: &mut cil::Interpreter,
    memory: &mut DebuggeeMemory<'_>,
    operator: &super::conversion::Operator,
    arg: Arg,
    lead: &str,
    source: &str,
) -> Result<cil::Value> {
    let value = to_stack(arg, &operator.from, memory, lead, source)?;
    let method = super::memory::method_id(operator.module_idx, operator.token);
    let instantiation = memory.instantiation(&[], &[]);
    match interpreter.invoke(memory, method, instantiation, vec![value], false) {
        Ok(Some(value)) => Ok(value),
        Ok(None) => Err(Error::Unsupported(format!("{lead}the conversion '{}' returned nothing", operator.call.name))),
        Err(cil::ExecError::Thrown { exception, type_name }) => {
            let what = type_name.clone().unwrap_or_else(|| "an exception".into());
            let sentence = format!("{lead}the conversion '{}' threw {what}", operator.call.name);
            let modules = memory.modules();
            Err(super::interpreter_threw(memory, interpreter, exception, type_name, sentence, modules))
        }
        Err(cil::ExecError::Budget(what)) => Err(Error::Message(format!("{lead}the conversion '{}' ran out of {what}", operator.call.name))),
        Err(other) => Err(Error::Unsupported(format!("{lead}{other}"))),
    }
}

/// §10.5.4's last step: what a user-defined conversion returned, taken on to the parameter by
/// a standard conversion where the two differ (`int` returned, `long` taken).
fn standard_after(value: cil::Value, returned: &str, param: &str, lead: &str) -> Result<cil::Value> {
    if returned == param {
        return Ok(value);
    }
    match (cs_type(returned), cs_type(param)) {
        (Some(from), Some(to)) => {
            let cs = super::intrinsic::as_primitive(from, &value)
                .ok_or_else(|| Error::Unsupported(format!("{lead}a converted '{returned}' could not be read back")))?;
            let converted = primitive::convert(&cs, to).map_err(|e| Error::Message(format!("{lead}{}", e.message())))?;
            cs_value_to_stack(&converted).ok_or_else(|| Error::Unsupported(format!("{lead}a converted '{param}' is a struct, and a struct on the interpreter's stack is not built")))
        }
        // A reference to a base class or an interface is the same reference.
        _ => Ok(value),
    }
}

/// §12.4.5 when no user-defined operator applies: the predefined operators, over what the
/// operands convert to. Each program type's operand is converted by the one implicit
/// conversion it declares to a C# primitive, and the primitive rules (`eval::primitive`)
/// then decide exactly as they decide for a primitive operand: `testStruct2 - 1` is
/// `(int)testStruct2 - 1`. A type with no such conversion leaves nothing that applies, and
/// that is C#'s CS0019. Handed back (`None`) where a predefined operator this does not
/// model could apply: reference equality, and a type converting to `string`, to a
/// nullable, or to more than one primitive.
fn predefined(op: Overloadable, args: Vec<Arg>, lead: &str, source: &str, frame: &FrameInfo, modules: &Modules) -> Option<Result<Carried>> {
    if matches!(op, Overloadable::Binary(csharp_expr::ast::BinaryOp::Equal | csharp_expr::ast::BinaryOp::NotEqual))
        && args.iter().any(|a| a.ty.as_ref().is_some_and(is_reference))
    {
        return None;
    }
    // Which conversion each program-type operand takes, decided before anything runs.
    let mut plans: Vec<Option<super::conversion::Operator>> = Vec::with_capacity(args.len());
    for arg in &args {
        let Some(Some(ty)) = operand_type(arg, modules) else {
            plans.push(None);
            continue;
        };
        let source_type = source_of(arg);
        let mut targets: Vec<super::conversion::Operator> = Vec::new();
        for (_, _, module_idx, td) in values::hierarchy(&ty, modules).unwrap_or_default() {
            let Some(module) = modules.get(module_idx) else { continue };
            for operator in super::conversion::implicit_operators(module, td, modules).unwrap_or_default() {
                if super::conversion::standard(&source_type, &operator.from) {
                    targets.push(operator);
                }
            }
        }
        if targets.iter().any(|t| !matches!(cs_type(&t.to), Some(ty) if ty != CsType::String)) {
            return None;
        }
        let mut distinct: Vec<String> = targets.iter().map(|t| t.to.clone()).collect();
        distinct.sort();
        distinct.dedup();
        match distinct.as_slice() {
            [] => return Some(Err(op.none_applies(&args))),
            // One target, perhaps declared at more than one level: §10.5.4 picks the
            // operator, as it would for an assignment to that type.
            [to] => match super::conversion::choose(targets, &source_type, to) {
                Ok(Some(operator)) => plans.push(Some(operator)),
                Ok(None) => return Some(Err(op.none_applies(&args))),
                Err(cs0457) => return Some(Err(Error::Message(cs0457))),
            },
            _ => {
                return Some(Err(Error::Unsupported(format!(
                    "{lead}'{}' converts implicitly to more than one predefined type, and choosing among the predefined operators for it is not built",
                    arg.type_name
                ))))
            }
        }
    }
    Some(predefined_run(op, args, plans, lead, source, frame, modules))
}

fn predefined_run(
    op: Overloadable,
    args: Vec<Arg>,
    plans: Vec<Option<super::conversion::Operator>>,
    lead: &str,
    source: &str,
    frame: &FrameInfo,
    modules: &Modules,
) -> Result<Carried> {
    let mut memory = DebuggeeMemory::new(modules, Some(&frame.frame)).with_frame_info(frame);
    let mut interpreter = cil::Interpreter::new(cil::Budget::default());
    let refused = op.none_applies(&args);
    let ambiguous = op.ambiguous(&args);
    let mut operands = Vec::with_capacity(args.len());
    for (arg, plan) in args.into_iter().zip(plans) {
        operands.push(match (plan, &arg.value) {
            (Some(operator), _) => {
                let to = cs_type(&operator.to).ok_or_else(|| Error::State("a conversion's target stopped being a primitive".into()))?;
                let converted = convert_in(&mut interpreter, &mut memory, &operator, arg, lead, source)?;
                let value = super::intrinsic::as_primitive(to, &converted)
                    .ok_or_else(|| Error::Unsupported(format!("{lead}a converted '{}' could not be read back", operator.to)))?;
                primitive::Operand::live(value)
            }
            (None, Carried::Computed(value)) => primitive::Operand::computed(value.clone(), arg.constant),
            (None, Carried::Live(value)) => match super::primitive_of(value, modules, frame) {
                Some(cs) => primitive::Operand::live(cs),
                None => return Err(refused),
            },
            (None, _) => return Err(refused),
        });
    }
    let answered = match (op, operands.as_slice()) {
        (Overloadable::Unary(u), [a]) => primitive::unary(u, a),
        (Overloadable::Binary(b), [l, r]) => primitive::binary(b, l, r),
        _ => return Err(refused),
    };
    // The primitive rules name the converted types; C# names the operands as written.
    match answered {
        Ok(value) => Ok(Carried::Computed(value)),
        Err(primitive::PrimError::NoBinaryOperator { .. } | primitive::PrimError::NoUnaryOperator { .. }) => Err(refused),
        Err(primitive::PrimError::Ambiguous { .. }) => Err(ambiguous),
        Err(e) => Err(Error::Message(e.message())),
    }
}

// =========================================================================================
// `??` over a class (C# §12.12)
// =========================================================================================

fn coalesce_operands(tree: &Expr) -> Option<(&Expr, &Expr)> {
    match &tree.kind {
        ExprKind::Paren(inner) => coalesce_operands(inner),
        ExprKind::Coalesce { left, right } => Some((left, right)),
        _ => None,
    }
}

/// What C# §12.12 asks of an operand's type.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Nullability {
    /// The `null` literal, which has no type.
    Literal,
    /// A class, an interface, an array, `string`, `object`: null is one of its values.
    Reference,
    /// A value type that is not `Nullable<T>`: `int`, `decimal`, a struct, an enum.
    Value,
    /// `T?`: the lifted rules, which this does not model.
    Nullable,
}

/// An operand's type as the `??` rules read it.
struct Side {
    name: String,
    nullability: Nullability,
    /// Its name and every type it converts to implicitly by a reference conversion.
    assignable: Vec<String>,
    ty: Option<ComPtr<ICorDebugType>>,
}

/// An evaluated operand's type. `None` for one with no value at all.
fn side_of_arg(arg: &Arg, modules: &Modules, frame: &FrameInfo) -> Option<Side> {
    let nullability = match &arg.value {
        // A `T?` first, whatever carries it: a call that returns `int?` comes back as the `T`
        // or a null (`ledger.Peek(2) ?? 5`), which read as a non-nullable `int` or the `null`
        // literal here, and CS0019 (found 2026-11-02; a local `int?` was never affected).
        Carried::Computed(_) | Carried::Copy(_) | Carried::Live(_) if arg.type_name.ends_with('?') => Nullability::Nullable,
        Carried::Computed(CsValue::Null) => Nullability::Literal,
        Carried::Computed(CsValue::String(_)) => Nullability::Reference,
        Carried::Computed(_) | Carried::Copy(_) => Nullability::Value,
        Carried::Typed { type_name, .. } if type_name.ends_with('?') => Nullability::Nullable,
        Carried::Typed { .. } | Carried::Built { .. } => Nullability::Reference,
        Carried::Live(value) => match super::primitive_of(value, modules, frame) {
            // `primitive_of` reads a `string` that holds null as `Null`.
            Some(CsValue::String(_) | CsValue::Null) => Nullability::Reference,
            Some(_) => Nullability::Value,
            None if arg.type_name.ends_with('?') => Nullability::Nullable,
            None => match values::peel(value) {
                Ok(peeled) if is_reference(&peeled.ty) => Nullability::Reference,
                Ok(_) => Nullability::Value,
                Err(_) => return None,
            },
        },
        Carried::Void | Carried::Lambda(_) => return None,
    };
    let mut assignable = arg.assignable_to.clone();
    if nullability == Nullability::Reference && !assignable.iter().any(|a| a == "object") {
        assignable.push("object".to_string());
    }
    Some(Side { name: arg.type_name.clone(), nullability, assignable, ty: arg.ty.clone() })
}

/// A static type as a [`Side`].
fn side_of_type(ty: &ComPtr<ICorDebugType>, modules: &Modules) -> Result<Side> {
    let name = types::type_name(ty, modules)?;
    let nullability = if is_reference(ty) {
        Nullability::Reference
    } else if name.ends_with('?') {
        Nullability::Nullable
    } else {
        Nullability::Value
    };
    let mut assignable = vec![name.clone()];
    if let Ok(classed) = class_type(ty, modules) {
        for (level, _, module_idx, td) in values::hierarchy(&classed, modules).unwrap_or_default() {
            if let Ok(n) = types::type_name(&level, modules) {
                assignable.push(n);
            }
            assignable.extend(interface_names(&level, module_idx, td, modules));
        }
    }
    if nullability == Nullability::Reference {
        assignable.push("object".to_string());
    }
    assignable.dedup();
    Ok(Side { name, nullability, assignable, ty: Some(ty.clone()) })
}

/// The type an operand *would* have, worked out without evaluating it: the right operand of
/// `??` is evaluated only when the left is null (§12.12), yet the operator's applicability is
/// a question about its type. A literal, a local or a field of `this`, and members, indexes
/// and calls off one, typed by their declarations as a short-circuited `?.` chain is
/// ([`static_step`]); `None` for anything else.
fn static_side(expr: &Expr, source: &str, frame: &FrameInfo, modules: &Modules) -> Option<Side> {
    match &expr.kind {
        ExprKind::Literal(Literal::Null) => {
            return Some(Side { name: "<null>".into(), nullability: Nullability::Literal, assignable: Vec::new(), ty: None });
        }
        ExprKind::Paren(inner) => return static_side(inner, source, frame, modules),
        // `b ?? c` on the right of another `??`: its own type, by the same rule.
        ExprKind::Coalesce { left, right } => {
            let (a, b) = (static_side(left, source, frame, modules)?, static_side(right, source, frame, modules)?);
            return match coalesce_rule(&a, &b, modules)? {
                Ok(Coalesced::Left) => Some(a),
                Ok(Coalesced::Right) => Some(b),
                Err(_) => None,
            };
        }
        _ => {}
    }
    let mut links = Vec::new();
    let root = walk(expr, &mut links)?;
    links.reverse();
    let mut ty = match root {
        Root::Literal(lit) => {
            let value = primitive::literal(&lit).ok()?;
            instantiate::named_type(instantiate::framework_name(value.ty().name())?, modules).ok()?
        }
        Root::Name { name, type_args } if type_args.is_empty() => {
            // A local is read, not run; so is a field of `this`. Nothing else is looked at.
            let locals = frames::locals(frame, modules).ok()?;
            let value = match locals.iter().find(|(n, _)| *n == name) {
                Some((_, v)) => v.clone(),
                None => {
                    let (_, this) = locals.iter().find(|(n, _)| n == "this")?;
                    values::member(this, &name, modules, Some(&frame.frame)).ok()?
                }
            };
            values::peel(&value).ok()?.ty
        }
        _ => return None,
    };
    for link in &links {
        ty = static_step(&ty, link, source, frame, modules).ok()??;
    }
    side_of_type(&ty, modules).ok()
}

/// Whether either type declares a user-defined implicit conversion, which §12.12's "an
/// implicit conversion exists" would have to count and this does not.
fn declares_conversions(side: &Side, modules: &Modules) -> bool {
    let Some(ty) = &side.ty else { return false };
    if !super::conversion::user_type(&side.name) {
        return false;
    }
    values::hierarchy(ty, modules)
        .unwrap_or_default()
        .iter()
        .any(|(level, ..)| declared_on(level, "op_Implicit", modules).is_some_and(|c| !c.is_empty()))
}

/// Which operand's type a `??` takes.
enum Coalesced {
    Left,
    Right,
}

/// §12.12's typing of `a ?? b`, from the two types alone: with `A` the type of `a`, a
/// non-nullable value type is CS0019; else the result type is `A` if `b` converts to it,
/// else `B` if `a` converts to that, else CS0019. `None` where a rule is not modelled: a
/// `T?` operand (the lifted rules), a boxing conversion, a user-defined conversion.
fn coalesce_rule(a: &Side, b: &Side, modules: &Modules) -> Option<std::result::Result<Coalesced, Error>> {
    let refused = || Error::Message(format!("Operator '??' cannot be applied to operands of type '{}' and '{}'", a.name, b.name));
    if a.nullability == Nullability::Nullable || b.nullability == Nullability::Nullable {
        return None;
    }
    if a.nullability == Nullability::Value {
        return Some(Err(refused()));
    }
    if declares_conversions(a, modules) || declares_conversions(b, modules) {
        return None;
    }
    Some(match (a.nullability, b.nullability) {
        (Nullability::Literal, Nullability::Reference) => Ok(Coalesced::Right),
        (Nullability::Literal, _) => Err(refused()),
        // A value-typed `b` reaches a reference `A` only by boxing, which is not modelled.
        (_, Nullability::Value) if a.name == "object" || b.assignable.contains(&a.name) => return None,
        (_, Nullability::Value) => Err(refused()),
        (_, Nullability::Literal) => Ok(Coalesced::Left),
        _ if b.name == a.name || b.assignable.contains(&a.name) => Ok(Coalesced::Left),
        _ if a.assignable.contains(&b.name) => Ok(Coalesced::Right),
        _ => Err(refused()),
    })
}

/// `a ?? b` where an operand is a class or struct of the program's -- the shape the fold
/// hands back -- as C# §12.12 types it: `a` is evaluated; `b` only when `a` is null, and its
/// type otherwise worked out from its declarations ([`static_side`]). With `A` the type of
/// `a`: a non-nullable value type is CS0019; else the result type is `A` if `b` converts to
/// it, else `B` if `a` converts to that, else CS0019. A null answer is a null *of the result
/// type*. Handed back (`None`) where a rule is not modelled: `T?` (the lifted rules), a
/// boxing conversion, a user-defined conversion, an operand this cannot type.
fn coalesce(tree: &Expr, left: &Expr, right: &Expr, source: &str, frame: &FrameInfo, modules: &Modules) -> Option<Result<Carried>> {
    let quoted = tree.span.slice(source).unwrap_or(source);
    let a = match argument(left, source, frame, modules) {
        Ok(a) => a,
        Err(Error::Unsupported(m)) if m.is_empty() => return None,
        Err(e) => return Some(Err(e)),
    };
    let a_side = side_of_arg(&a, modules, frame)?;
    let a_is_null = match &a.value {
        Carried::Live(v) => values::is_null_reference(v),
        Carried::Computed(CsValue::Null) | Carried::Typed { value: None, .. } => true,
        _ => false,
    };
    // `b` is evaluated only when it is needed: when `a` is null.
    let (b, b_side) = if a_is_null && a_side.nullability != Nullability::Value {
        let b = match argument(right, source, frame, modules) {
            Ok(b) => b,
            Err(Error::Unsupported(m)) if m.is_empty() => return None,
            Err(e) => return Some(Err(e)),
        };
        let side = side_of_arg(&b, modules, frame)?;
        (Some(b), side)
    } else {
        match static_side(right, source, frame, modules) {
            Some(side) => (None, side),
            None if a_side.nullability == Nullability::Value => return None,
            None => {
                let b_text = right.span.slice(source).unwrap_or_default();
                return Some(Err(Error::Unsupported(format!(
                    "'{quoted}' is not evaluated: '{b_text}' is evaluated only when the left operand is null, and its type is not worked out without evaluating it"
                ))));
            }
        }
    };
    let result_type = match coalesce_rule(&a_side, &b_side, modules)? {
        Ok(Coalesced::Left) => a_side.name.clone(),
        Ok(Coalesced::Right) => b_side.name.clone(),
        Err(e) => return Some(Err(e)),
    };
    let chosen = if a_is_null { b.map(|b| b.value) } else { Some(a.value) };
    Some(Ok(match chosen {
        Some(Carried::Live(v)) if values::is_null_reference(&v) => Carried::Typed { value: None, type_name: result_type },
        Some(Carried::Computed(CsValue::Null) | Carried::Typed { value: None, .. }) => Carried::Typed { value: None, type_name: result_type },
        Some(other) => other,
        None => return Some(Err(Error::State("the right operand of '??' was needed and not evaluated".into()))),
    }))
}

/// An operator expression the fold handed back, for `eval::evaluate_in`.
pub fn evaluate_operator(tree: &Expr, source: &str, frame: &FrameInfo, modules: &Modules) -> Option<Result<ComPtr<ICorDebugValue>>> {
    if let Some(cast) = primitive_cast_of_object(tree, source, frame, modules) {
        return Some(cast.and_then(carried_result));
    }
    Some(user_operator(tree, source, frame, modules)?.and_then(carried_result))
}

// =========================================================================================
// Array creation (C# §12.8.17.5)
// =========================================================================================

/// `new T[] { a, b }`, `new T[n]` (zeroed), `new T[n] { ... }` (`n` must be the count, a
/// constant) and `new[] { a, b }` (the element type is the elements' best common type, C#
/// §12.6.3.15, here: one type all of them convert to implicitly, else CS0826): a
/// single-dimensional array built in an interpretation's heap, each element converted to the
/// element type as an argument is to a parameter (CS0029 where it does not convert). It is
/// handed to the chain walk with its interpretation, as `Where`'s iterator is.
///
/// **How one renders, decided by the struct-copy rule's reasoning** (the user's 2026-10-24
/// decision shows a struct copy read-only): a copy has no identity, so showing its fields shows
/// a value the program could hold too; an array is an object, and showing one shows an object
/// the program does not have -- question 8's stage 2, which is not decided. So an array the
/// expression built is consumed (`.Length`, `[i]`, a call on it) and **refused as an answer**,
/// with the same sentence as any object the interpretation built. Never shown as if the program
/// held it.
fn new_array<'a>(new: &Expr, source: &str, frame: &'a FrameInfo, modules: &'a Modules) -> Result<(Carried, Kept<'a>)> {
    let ExprKind::New { ty, initializer, array_sizes, .. } = &new.kind else {
        return Err(Error::State("an array creation that is not one".into()));
    };
    let quoted = new.span.slice(source).unwrap_or_default();
    let lead = format!("'{quoted}' is not evaluated: ");
    let (element_ref, length) = match (ty, array_sizes.as_slice()) {
        (Some(t), []) if t.array_ranks == [1] => {
            let mut element = t.clone();
            element.array_ranks.clear();
            (Some(element), None)
        }
        (Some(t), [size]) if t.array_ranks.is_empty() => (Some(t.clone()), Some(size)),
        (None, []) => (None, None),
        _ => {
            return Err(Error::Unsupported(format!(
                "{lead}only a single-dimensional array is built here (a jagged or multi-dimensional one is not)"
            )))
        }
    };
    let mut elements = Vec::with_capacity(initializer.len());
    let mut texts = Vec::with_capacity(initializer.len());
    for expr in initializer {
        texts.push(expr.span.slice(source).unwrap_or_default().to_string());
        elements.push(argument(expr, source, frame, modules).map_err(|e| match e {
            Error::Unsupported(m) if m.is_empty() => Error::Unsupported(format!(
                "{lead}its element '{}' is not evaluated",
                expr.span.slice(source).unwrap_or_default()
            )),
            other => other,
        })?);
    }
    let length = match length {
        None => None,
        Some(size) => {
            let n = match fold::fold(size, &mut fold::ConstantsOnly).ok().and_then(|o| primitive::convert(&o.value, CsType::Int).ok().map(|v| (v, o.constant))) {
                Some((CsValue::Int(n), constant)) if n >= 0 => (n as usize, constant),
                Some((CsValue::Int(_), _)) => return Err(Error::Message(format!("{lead}the size of an array cannot be negative"))),
                _ => return Err(Error::Unsupported(format!("{lead}its size is not a constant this evaluates"))),
            };
            if !initializer.is_empty() && (!n.1 || n.0 != initializer.len()) {
                return Err(Error::Message(if n.1 {
                    format!("An array initializer of length '{}' is expected", n.0)
                } else {
                    "A constant value is expected".to_string()
                }));
            }
            if n.0 > 4096 {
                return Err(Error::Unsupported(format!("{lead}an array of {} elements is more than this builds", n.0)));
            }
            Some(n.0)
        }
    };
    let element_ty = match &element_ref {
        Some(t) => instantiate::type_from_ast(t, frame, modules)?,
        None => best_common_type(&elements, modules).ok_or_else(|| Error::Message("No best type found for implicitly-typed array".to_string()))?,
    };
    let element_name = types::type_name(&element_ty, modules)?;
    for (arg, text) in elements.iter().zip(&texts) {
        if conversion(arg, &element_name, None).is_none() {
            // C#'s CS0031 for a constant that does not fit, CS0029 for anything else.
            let fits_some_way = matches!(&arg.value, Carried::Computed(v) if cs_type(&element_name).is_some_and(|t| primitive::cast(t, v).is_ok()));
            return Err(Error::Message(if arg.constant && fits_some_way && cs_type(&arg.type_name).is_some() {
                format!("Constant value '{text}' cannot be converted to a '{element_name}'")
            } else {
                format!("Cannot implicitly convert type '{}' to '{element_name}'", arg.type_name)
            }));
        }
    }
    let module = modules.iter().next().map(|(_, m)| m).ok_or_else(|| Error::State("no module is loaded".into()))?;
    let array_ty = instantiate::composite(module, ELEMENT_TYPE_SZARRAY, 1, &element_ty)?;
    let type_name = types::type_name(&array_ty, modules)?;
    let mut memory = DebuggeeMemory::new(modules, Some(&frame.frame)).with_frame_info(frame);
    let mut interpreter = cil::Interpreter::new(cil::Budget::default());
    let mut items = Vec::with_capacity(elements.len());
    if elements.is_empty() {
        for _ in 0..length.unwrap_or(0) {
            items.push(memory.zero_value(&element_ty).map_err(|e| Error::Unsupported(format!("{lead}{e}")))?);
        }
    } else {
        for mut arg in elements {
            // A constant reaches a narrower element type by C#'s constant conversion
            // (`new byte[] { 1, 2 }`), which `conversion` has already allowed; the call site's
            // conversion knows only the implicit ones, so the value is converted here.
            if let (true, Carried::Computed(v), Some(target)) = (arg.constant, &arg.value, cs_type(&element_name)) {
                if let Ok(converted) = primitive::cast(target, v) {
                    arg.value = Carried::Computed(converted);
                }
            }
            items.push(to_stack_boxed(arg, &element_name, &mut memory, &mut interpreter, &lead, source, modules)?);
        }
    }
    let (array_id, element_id) = (memory.type_id(&array_ty), memory.type_id(&element_ty));
    let value = interpreter
        .build_array(array_id, element_id, items)
        .ok_or_else(|| Error::Message(format!("{lead}the evaluation ran out of heap")))?;
    Ok((Carried::Built { value, ty: array_ty, type_name, lead }, Kept { memory, interpreter }))
}

/// The best common type of `new[] { ... }`'s elements, narrowly: the one element type every
/// element converts to implicitly. `None` when there is none, which is C#'s CS0826 -- `null`
/// on its own included.
fn best_common_type(elements: &[Arg], modules: &Modules) -> Option<ComPtr<ICorDebugType>> {
    let candidates: Vec<&Arg> = elements.iter().filter(|a| a.ty.is_some()).collect();
    for candidate in &candidates {
        if elements.iter().all(|a| conversion(a, &candidate.type_name, None).is_some()) {
            return candidate.ty.clone().or_else(|| named_type_of(&candidate.type_name, modules));
        }
    }
    None
}

// =========================================================================================
// Tuple literals (C# §12.8.6)
// =========================================================================================

/// `(a, 2)`: a `System.ValueTuple<A, B>` with `Item1`, `Item2` as the elements, each evaluated
/// as an argument is and converted to its own type. **A struct copy the evaluation holds**, and
/// so shown as the user's 2026-10-24 decision shows every copy: read-only, with its fields
/// (an edit is CS1612), its `ToString` as its presentation where one runs, a member read through
/// it. The element names -- written, or inferred from a name -- are the compiler's aliases for
/// `ItemN` and are handed back with it.
/// Two to seven elements; an element with no type of its own (`null`) is C#'s CS8135.
fn tuple_literal(tuple: &Expr, source: &str, frame: &FrameInfo, modules: &Modules) -> Result<(values::StructCopy, Vec<Option<String>>)> {
    let ExprKind::Tuple(elements) = &tuple.kind else { return Err(Error::State("a tuple that is not one".into())) };
    let quoted = tuple.span.slice(source).unwrap_or_default();
    let lead = format!("'{quoted}' is not evaluated: ");
    if elements.len() > 7 {
        return Err(Error::Unsupported(format!("{lead}a tuple of more than seven elements nests a ValueTuple in its Rest field, which is not built here")));
    }
    let mut args = Vec::with_capacity(elements.len());
    for element in elements {
        let text = element.value.span.slice(source).unwrap_or_default();
        let arg = argument(&element.value, source, frame, modules).map_err(|e| match e {
            Error::Unsupported(m) if m.is_empty() => Error::Unsupported(format!("{lead}its element '{text}' is not evaluated")),
            other => other,
        })?;
        if arg.ty.is_none() {
            return Err(Error::Message(format!("{lead}its element '{text}' has no type, so the tuple has none (C# needs a target type for it)")));
        }
        args.push(arg);
    }
    let types: Vec<ComPtr<ICorDebugType>> = args.iter().filter_map(|a| a.ty.clone()).collect();
    let full = format!("System.ValueTuple`{}", types.len());
    let (_, module, td) = modules.find_type(&full).ok_or_else(|| Error::Message(format!("{lead}the type '{full}' is not loaded in the debuggee")))?;
    let class = com_get!(module.raw, GetClassFromToken => ICorDebugClass, td)?;
    let tuple_ty = instantiate::instantiate(&class, &types, modules)?;
    let mut memory = DebuggeeMemory::new(modules, Some(&frame.frame)).with_frame_info(frame);
    let zero = memory.zero_value(&tuple_ty).map_err(|e| Error::Unsupported(format!("{lead}{e}")))?;
    let cil::Value::Struct { ty, mut fields } = zero else {
        return Err(Error::Unsupported(format!("{lead}its ValueTuple is not a struct here")));
    };
    if fields.len() != args.len() {
        return Err(Error::Unsupported(format!("{lead}its ValueTuple has {} fields for {} elements", fields.len(), args.len())));
    }
    for (slot, arg) in fields.iter_mut().zip(args) {
        let element = arg.type_name.clone();
        slot.1 = to_stack(arg, &element, &mut memory, &lead, source)?;
    }
    // A name written, else the one C# infers from an element that is a name or a member
    // access (§12.8.6's projection initializers): `(this_i, 2).this_i` is `Item1`.
    let names = elements
        .iter()
        .map(|e| {
            e.name.clone().or_else(|| match &e.value.kind {
                ExprKind::Ident { name, type_args } if type_args.is_empty() => Some(name.clone()),
                ExprKind::Member { name, type_args, .. } if type_args.is_empty() => Some(name.clone()),
                _ => None,
            })
        })
        .collect();
    match memory.struct_copy(&cil::Value::Struct { ty, fields }).map_err(|e| Error::Unsupported(format!("{lead}{e}")))? {
        Some(copy) => Ok((copy, names)),
        None => Err(Error::Unsupported(format!("{lead}its ValueTuple could not be held as a copy"))),
    }
}

// =========================================================================================
// `x is T` (C# §12.12.12)
// =========================================================================================

/// `x is T`: whether `x`'s value is non-null and its **runtime** type converts to `T` by a
/// reference, boxing or unboxing conversion -- `T?` tests `T`. The operand is evaluated as an
/// argument is; the test reads its type and runs nothing. A type pattern beyond this (`is
/// null`, `is not T`, `is T name`) is not in the grammar yet, and is refused as a parse.
pub(super) fn is_type_test(operand: &Expr, ty: &TypeRef, source: &str, frame: &FrameInfo, modules: &Modules) -> Result<bool> {
    let mut bare = operand;
    while let ExprKind::Paren(inner) = &bare.kind {
        bare = inner;
    }
    if matches!(bare.kind, ExprKind::Lambda { .. }) {
        return Err(Error::Message(
            "The first operand of an 'is' or 'as' operator may not be a lambda expression, anonymous method, or method group.".into(),
        ));
    }
    let mut target = ty.clone();
    target.nullable = false;
    let target = instantiate::type_from_ast(&target, frame, modules)?;
    let arg = argument(operand, source, frame, modules)?;
    let from = match &arg.value {
        Carried::Computed(CsValue::Null) | Carried::Typed { value: None, .. } => return Ok(false),
        Carried::Live(v) if values::is_null_reference(v) => return Ok(false),
        Carried::Live(v) => values::peel(v)?.ty,
        Carried::Computed(v) | Carried::Typed { value: Some(v), .. } => match named_type_of(v.ty().name(), modules) {
            Some(t) => t,
            None => return Err(Error::Unsupported(format!("'{}' is not tested: its type is not loaded", operand.span.slice(source).unwrap_or_default()))),
        },
        Carried::Copy(copy) => copy.ty.clone(),
        Carried::Void => return Err(Error::Message("an expression that returns no value cannot be an operand".into())),
        Carried::Lambda(_) => return Err(Error::Message(LAMBDA_IS_NOT_A_VALUE.into())),
        Carried::Built { lead, type_name, .. } => return Err(built_refusal(lead, type_name)),
    };
    let mut memory = DebuggeeMemory::new(modules, Some(&frame.frame));
    memory.is_instance_of(&from, &target).map_err(|e| {
        Error::Unsupported(format!("'{}' is not evaluated: {e}", operand.span.slice(source).unwrap_or_default()))
    })
}

// =========================================================================================
// The static type: interfaces and casts (C# §12.8.7, §12.9.7; 2026-10-25)
// =========================================================================================

/// The flags of the type definition behind a class or value type; `None` for a type with no
/// class to ask (a primitive, an array, a type in a module not loaded).
fn type_def_flags(ty: &ComPtr<ICorDebugType>, modules: &Modules) -> Option<u32> {
    let class = com_get!(ty, GetClass => ICorDebugClass).ok()?;
    let (module, td) = modules.for_class(&class).ok()?;
    module.metadata.type_def_props(td).ok().map(|p| p.flags)
}

/// Whether a type is an interface (`tdInterface`, II.23.1.15).
fn is_interface(ty: &ComPtr<ICorDebugType>, modules: &Modules) -> bool {
    let mut et = 0u32;
    if com_call!(ty, GetType, &mut et).is_err() || et != ELEMENT_TYPE_CLASS {
        return false;
    }
    type_def_flags(ty, modules).is_some_and(|f| f & tdInterface as u32 != 0)
}

/// Whether nothing can derive from a type: a `sealed` class, a value type, an array, a string.
fn is_sealed(ty: &ComPtr<ICorDebugType>, modules: &Modules) -> bool {
    let mut et = 0u32;
    if com_call!(ty, GetType, &mut et).is_err() {
        return false;
    }
    match et {
        ELEMENT_TYPE_CLASS => type_def_flags(ty, modules).is_some_and(|f| f & tdSealed as u32 != 0),
        ELEMENT_TYPE_OBJECT => false,
        _ => true,
    }
}

/// An interface and every interface it extends, each under the arguments its row names
/// (`IList<int>`, then `ICollection<int>`, `IEnumerable<int>`, `IEnumerable`): where C#
/// looks for a member of an interface-typed value (§18.4.6).
fn interface_levels(iface: &ComPtr<ICorDebugType>, modules: &Modules) -> Vec<ComPtr<ICorDebugType>> {
    let mut out: Vec<ComPtr<ICorDebugType>> = vec![iface.clone()];
    let mut seen: Vec<String> = vec![types::type_name(iface, modules).unwrap_or_default()];
    let mut next = 0;
    while next < out.len() && out.len() < 64 {
        let level = out[next].clone();
        next += 1;
        let Ok(class) = com_get!(level, GetClass => ICorDebugClass) else { continue };
        let Ok((module, td)) = modules.for_class(&class) else { continue };
        let class_args = types::type_parameters(&level).unwrap_or_default();
        for ii in module.metadata.enum_interface_impls(td).unwrap_or_default() {
            let Ok((_, token)) = module.metadata.interface_impl_props(ii) else { continue };
            let base = match token >> 24 {
                0x1b => instantiate::type_from_typespec(module, token, &class_args, &[], modules).ok(),
                _ => instantiate::class_of_token(module, token, modules)
                    .ok()
                    .and_then(|(_, c)| instantiate::instantiate(&c, &[], modules).ok()),
            };
            let Some(base) = base else { continue };
            let name = types::type_name(&base, modules).unwrap_or_default();
            if !seen.contains(&name) {
                seen.push(name);
                out.push(base);
            }
        }
    }
    out
}

/// The interface, of `iface` and the interfaces it extends, that declares an instance method
/// named `method` -- a getter taking nothing, with `getter`. `None` where none does, and the
/// caller looks on the runtime type as before.
fn interface_declaring(iface: &ComPtr<ICorDebugType>, method: &str, getter: bool, modules: &Modules) -> Option<ComPtr<ICorDebugType>> {
    interface_levels(iface, modules).into_iter().find(|level| {
        declared_on(level, method, modules).is_some_and(|found| found.iter().any(|c| !c.is_static && (!getter || c.shape.is_empty())))
    })
}

/// Whether a member chain the Phase 1 walk would take reaches a member through a value whose
/// static type is an interface that declares it -- `iterator.Current` on an `IEnumerator`
/// local -- and so must be bound on the interface, which that walk, looking members up by
/// name on the runtime type, cannot do. Then the chain is walked here, as one with a call in
/// it is; `None` leaves it to the Phase 1 walk exactly as before (2026-10-25). `locals` is the
/// frame's (`frames::locals`), which that walk reads too.
pub(super) fn through_interface(
    tree: &Expr,
    source: &str,
    locals: &[(String, ComPtr<ICorDebugValue>)],
    frame: &FrameInfo,
    modules: &Modules,
) -> Option<Result<ComPtr<ICorDebugValue>>> {
    let mut links = Vec::new();
    let root = walk(tree, &mut links)?;
    links.reverse();
    let Root::Name { name, type_args } = &root else { return None };
    if !type_args.is_empty() || !links.iter().any(|l| matches!(l, Link::Member { .. })) {
        return None;
    }
    let mut ty = name_declared_type_among(name, locals, source, frame, modules)?;
    for (at, link) in links.iter().enumerate() {
        if let Link::Member { name, .. } = link {
            if is_interface(&ty, modules) && interface_declaring(&ty, &format!("get_{name}"), true, modules).is_some() {
                return Some(run_chain(Chain { root, links }, source, frame, modules));
            }
        }
        // Only a link's *receiver* is asked about, so the last link's own type never is:
        // typing it (`text.Length` looks `Length` up through System.String's hierarchy) was
        // most of what this walk cost a chain that is not through an interface (2026-11-01).
        if at + 1 == links.len() {
            break;
        }
        ty = static_step(&ty, link, source, frame, modules).ok()??;
    }
    None
}

/// Whether C# has *any* conversion from the reference or value type `from` to the reference
/// type `to` -- implicit, or explicit and checked at run time (§10.2.8, §10.3.5) -- so that a
/// cast that fails is the program's InvalidCastException and not the compiler's CS0030.
/// Interfaces convert to and from anything that could implement them: a class that is not
/// sealed, another interface; a sealed class, a struct, an array or a string only to what it
/// implements. An interface walk that cannot complete says yes, so CS0030 is claimed only
/// where it is proved.
fn conversion_exists(from: &ComPtr<ICorDebugType>, to: &ComPtr<ICorDebugType>, memory: &mut DebuggeeMemory<'_>, modules: &Modules) -> bool {
    // `S?` converts to a reference type exactly where `S` boxes to it (§10.2.9, §10.3.5): the
    // explicit cast `(IComparable)someInt` is a boxing of the `int` (2026-10-31; it was CS0030).
    if let Some(underlying) = nullable_underlying(from, modules) {
        return conversion_exists(&underlying, to, memory, modules);
    }
    if types::type_name(from, modules).is_ok_and(|n| n == "object") {
        return true;
    }
    if memory.is_instance_of(from, to).unwrap_or(true) {
        return true;
    }
    // A value type converts to a reference type only by boxing, which the line above asked.
    if !is_reference(from) {
        return false;
    }
    if memory.is_instance_of(to, from).unwrap_or(true) {
        return true;
    }
    match (is_interface(from, modules), is_interface(to, modules)) {
        (true, true) => true,
        (false, true) => !is_sealed(from, modules),
        (true, false) => !is_sealed(to, modules),
        (false, false) => false,
    }
}

/// `(T)x` where `T` is a reference type (C# §12.9.7): `x` converted by an identity, reference
/// or boxing conversion, or by an explicit reference conversion checked against the value's
/// runtime type. Nothing runs and nothing is made in the program:
///
/// - a reference whose runtime type converts to `T` is the same reference, live -- the static
///   type changes and the rest of the chain is bound on it;
/// - a null is a null of `T`;
/// - a C# primitive boxed to `object`, `System.ValueType` or an interface it implements is
///   carried as the value at the static type `T` (`Carried::Typed`), shown as the value, as a
///   box a call returns is; a struct boxed by a cast is refused by name (a box of a copy is
///   not built here);
/// - a reference whose runtime type does not convert throws InvalidCastException, as the
///   program would; and where no conversion exists between the static types at all, it is
///   the compiler's CS0030, in its words.
///
/// A target that is a value type -- an unboxing, a user-defined or a numeric conversion to an
/// enum or a struct -- is refused by name.
fn cast_to(target: &ComPtr<ICorDebugType>, operand: &Expr, quoted: &str, source: &str, frame: &FrameInfo, modules: &Modules) -> Result<Carried> {
    let lead = format!("'{quoted}' is not evaluated: ");
    let target_name = types::type_name(target, modules)?;
    if !is_reference(target) {
        return Err(Error::Unsupported(format!(
            "{lead}a cast to the value type '{target_name}' (an unboxing, or an explicit conversion to it) is not built"
        )));
    }
    let mut bare = operand;
    while let ExprKind::Paren(inner) = &bare.kind {
        bare = inner;
    }
    if matches!(bare.kind, ExprKind::Lambda { .. }) {
        return Err(Error::Message(format!(
            "Cannot convert lambda expression to type '{target_name}' because it is not a delegate type"
        )));
    }
    let cs0030 = |from: &str| Error::Message(format!("Cannot convert type '{from}' to '{target_name}'"));
    // The program's `castclass` would raise it: a typed throw (EVALUATOR.md section 8
    // question 4), answered as one, with the sentence it read as inline. No object to open.
    let threw = || Error::thrown("System.InvalidCastException", format!("{lead}the cast threw System.InvalidCastException"), None);
    let declared = declared_type(operand, source, frame, modules);
    let arg = argument(operand, source, frame, modules).map_err(|e| match e {
        Error::Unsupported(m) if m.is_empty() => Error::Unsupported(format!(
            "{lead}its operand '{}' is not evaluated",
            operand.span.slice(source).unwrap_or_default()
        )),
        other => other,
    })?;
    let mut memory = DebuggeeMemory::new(modules, Some(&frame.frame));
    // The compiler's question first, on the static types where they are known.
    if let Some(from) = &declared {
        if !conversion_exists(from, target, &mut memory, modules) {
            return Err(cs0030(&types::type_name(from, modules)?));
        }
    }
    match arg.value {
        Carried::Void => Err(Error::Message("an expression that returns no value cannot be an operand".into())),
        Carried::Lambda(_) => Err(Error::Message(LAMBDA_IS_NOT_A_VALUE.into())),
        Carried::Built { lead, type_name, .. } => Err(built_refusal(&lead, &type_name)),
        Carried::Computed(CsValue::Null) | Carried::Typed { value: None, .. } => Ok(Carried::Typed { value: None, type_name: target_name }),
        Carried::Live(v) if values::is_null_reference(&v) => Ok(Carried::Typed { value: None, type_name: target_name }),
        Carried::Live(v) => {
            let peeled = values::peel(&v)?;
            // A box the program holds (`IEnumerator boxed = list.GetEnumerator()`) is a
            // reference: it is tested by what it holds, and stays the program's box.
            let boxed_by_program = v.cast::<ICorDebugReferenceValue>().is_ok();
            if !is_reference(&peeled.ty) && !boxed_by_program {
                // A `Nullable<T>` the program holds, of a C# primitive `T`: its box is a null
                // where it has no value, else a box of its `T` (§10.2.9), as a computed `T?`'s
                // is below (2026-10-31; `(object)someInt` was refused as a struct's box).
                if let Some(held) = nullable_held(&Carried::Live(v.clone()), modules) {
                    return match held {
                        None => Ok(Carried::Typed { value: None, type_name: target_name }),
                        Some(cs) => box_by_cast(cs, &target_name, &mut memory, target, modules, &cs0030),
                    };
                }
                // A value the program holds, by value: a primitive boxes as a computed one
                // does; a struct's box would be a copy, which a cast does not make here.
                return match super::primitive_of(&v, modules, frame) {
                    Some(cs) => box_by_cast(cs, &target_name, &mut memory, target, modules, &cs0030),
                    None => Err(Error::Unsupported(format!(
                        "{lead}boxing a struct makes a copy of it, and a cast's box of a struct is not built"
                    ))),
                };
            }
            match memory.is_instance_of(&peeled.ty, target) {
                Ok(true) => Ok(Carried::Live(v)),
                Ok(false) if declared.is_none() && !conversion_exists(&peeled.ty, target, &mut memory, modules) => {
                    Err(cs0030(&types::type_name(&peeled.ty, modules)?))
                }
                Ok(false) => Err(threw()),
                Err(e) => Err(Error::Unsupported(format!("{lead}{e}"))),
            }
        }
        // A computed string is a reference: the same string, at the static type `T`.
        Carried::Computed(CsValue::String(text)) => {
            let string = named_type_of("string", modules).ok_or_else(|| Error::Unsupported(format!("{lead}System.String is not loaded")))?;
            match memory.is_instance_of(&string, target) {
                Ok(true) => Ok(Carried::Computed(CsValue::String(text))),
                Ok(false) => Err(cs0030("string")),
                Err(e) => Err(Error::Unsupported(format!("{lead}{e}"))),
            }
        }
        Carried::Computed(cs) | Carried::Typed { value: Some(cs), .. } => box_by_cast(cs, &target_name, &mut memory, target, modules, &cs0030),
        // A `Nullable<T>` copy a call returned boxes as the `T?` it is (2026-10-31).
        Carried::Copy(copy) if nullable_copy_value(&copy).is_some() => match nullable_copy_value(&copy).flatten() {
            None => Ok(Carried::Typed { value: None, type_name: target_name }),
            Some(cs) => box_by_cast(cs, &target_name, &mut memory, target, modules, &cs0030),
        },
        Carried::Copy(_) => Err(Error::Unsupported(format!(
            "{lead}boxing a struct makes a copy of it, and a cast's box of a struct is not built"
        ))),
    }
}

/// A C# primitive value cast to the reference type `target`: a boxing conversion where its
/// framework struct converts to `target` (§10.2.9), carried as the value at the static type;
/// CS0030 where it does not.
fn box_by_cast(
    cs: CsValue,
    target_name: &str,
    memory: &mut DebuggeeMemory<'_>,
    target: &ComPtr<ICorDebugType>,
    modules: &Modules,
    cs0030: &dyn Fn(&str) -> Error,
) -> Result<Carried> {
    let from = cs.ty().name();
    let Some(ty) = named_type_of(from, modules) else { return Err(cs0030(from)) };
    if memory.is_instance_of(&ty, target).unwrap_or(false) {
        Ok(Carried::Typed { value: Some(cs), type_name: target_name.to_string() })
    } else {
        Err(cs0030(from))
    }
}

/// A cast to `string`, or to a C# primitive, that the fold handed back because its operand is
/// not a primitive (`(string)(object)text`, `(int)(object)5`): the reference cast for
/// `string`, a refusal by name for the rest (an unboxing is not built).
fn primitive_cast_of_object(tree: &Expr, source: &str, frame: &FrameInfo, modules: &Modules) -> Option<Result<Carried>> {
    let mut bare = tree;
    while let ExprKind::Paren(inner) = &bare.kind {
        bare = inner;
    }
    let ExprKind::Cast { ty, operand } = &bare.kind else { return None };
    let target = fold::primitive_type(ty)?;
    let quoted = bare.span.slice(source).unwrap_or_default();
    Some((|| {
        let ty = instantiate::type_from_ast(ty, frame, modules)?;
        if target == CsType::String {
            return cast_to(&ty, operand, quoted, source, frame, modules);
        }
        Err(Error::Unsupported(format!(
            "'{quoted}' is not evaluated: a cast to the value type '{}' from a value that is not a C# primitive (an unboxing, or an explicit conversion) is not built",
            target.name()
        )))
    })())
}

// =========================================================================================
// What `eval::patterns` needs of the binder (2026-10-25)
// =========================================================================================

/// A pattern's input, evaluated as an argument is: the program's value where there is one,
/// the C# primitive it holds or was computed as, a struct copy, or a typed null.
pub(super) struct PatternInput {
    pub(super) live: Option<ComPtr<ICorDebugValue>>,
    pub(super) value: Option<CsValue>,
    pub(super) copy: Option<values::StructCopy>,
    pub(super) null: bool,
}

/// [`PatternInput`] for `operand`: refused as an argument would be (a lambda, `void`, an
/// object the interpretation built).
pub(super) fn pattern_input(operand: &Expr, source: &str, frame: &FrameInfo, modules: &Modules) -> Result<PatternInput> {
    let arg = argument(operand, source, frame, modules)?;
    let none = PatternInput { live: None, value: None, copy: None, null: false };
    Ok(match arg.value {
        Carried::Live(v) => {
            let null = values::is_null_reference(&v);
            PatternInput { live: Some(v), null, ..none }
        }
        Carried::Computed(CsValue::Null) => PatternInput { null: true, ..none },
        Carried::Computed(v) => PatternInput { value: Some(v), ..none },
        Carried::Typed { value, .. } => PatternInput { null: value.is_none(), value, ..none },
        Carried::Copy(copy) => PatternInput { copy: Some(copy), ..none },
        Carried::Void => return Err(Error::Message("an expression that returns no value cannot be an operand".into())),
        Carried::Lambda(_) => {
            return Err(Error::Message(
                "The first operand of an 'is' or 'as' operator may not be a lambda expression, anonymous method, or method group.".into(),
            ))
        }
        Carried::Built { lead, type_name, .. } => return Err(built_refusal(&lead, &type_name)),
    })
}

/// The type `expr` is *declared* as, worked out without evaluating it: a literal's, a
/// local's or a parameter's slot (not the type of what it holds -- an `object` local holding
/// 42 is an `object`), a field or property of the frame's class by its declaration, and
/// members, indexes and calls off one by theirs ([`static_step`]). `None` for anything
/// else: an operator, a lambda's parameter, a bare call.
pub(super) fn declared_type(expr: &Expr, source: &str, frame: &FrameInfo, modules: &Modules) -> Option<ComPtr<ICorDebugType>> {
    if let ExprKind::Paren(inner) = &expr.kind {
        return declared_type(inner, source, frame, modules);
    }
    let mut links = Vec::new();
    let root = walk(expr, &mut links)?;
    links.reverse();
    let mut ty = match root {
        Root::Literal(lit) => {
            let value = primitive::literal(&lit).ok()?;
            instantiate::named_type(instantiate::framework_name(value.ty().name())?, modules).ok()?
        }
        Root::Keyword(_) => return None,
        Root::Name { name, type_args } if type_args.is_empty() => name_declared_type(&name, source, frame, modules)?,
        // A cast's type is its target (2026-10-25).
        Root::Cast { ty, .. } => instantiate::type_from_ast(&ty, frame, modules).ok()?,
        _ => return None,
    };
    for link in &links {
        ty = static_step(&ty, link, source, frame, modules).ok()??;
    }
    Some(ty)
}

/// The static type of `expr` as C# works it out from declarations, for the one surface that
/// names a static type an evaluation never reached: a throw's DAP `type`, which Visual Studio
/// reads `declared {thrown}` (`EVALUATOR.md` section 8 question 4, the user's decision of
/// 2026-10-31). **Nothing is evaluated**: every type comes from a declaration (a local's or
/// parameter's slot, a field, a getter's or a method's return type), a cast's target, a
/// literal, or C#'s operator rules over those ([`expression_static_type`]). `None` where
/// declarations do not say -- a lambda, an argument nothing types, an overload set the binder
/// could not choose from without values -- and the throw is named by the exception's type
/// alone rather than by a guess.
pub(super) fn static_type_name(expr: &Expr, source: &str, frame: &FrameInfo, modules: &Modules) -> Option<String> {
    let ty = expression_static_type(expr, source, frame, modules)?;
    types::type_name(&ty, modules).ok()
}

/// [`static_type_name`]'s type (2026-10-31, the throw-type walk's gaps closed):
///
/// - a chain ([`chain_static_type`]): rooted at a local, a parameter, a member of the frame's
///   class, a literal, a cast, a bare call of the frame's class, a type-qualified or a
///   keyword-qualified static (`Probes.FiveAsLong`, `int.Parse(s)`), **a parenthesised
///   operator or cast** (`(noneInt + 1).Value`, `((int?)null).Value`: the operator's type,
///   then the members) and **a parenthesised `?.` group** (`(child_null?.i_child).Value`: the
///   group's lifted type, then the members), each link by its declaration -- a call by the
///   binder's own overload resolution and type inference run on argument types worked out the
///   same way ([`static_call_type`]), which types a generic method (`Array.FindIndex(maybes,
///   ..)`, `ConvertAll`) and an extension method (`Select(..).Last()`) without running either;
/// - **lifted at the end where the chain's own spine has a `?.` or `?[`** and it answers a
///   non-nullable value type (C# §12.8.8: `a?.Count` is an `int?`);
/// - an operator over C# primitives or their `T?`, by the lifted rules
///   ([`lambda_body_type_lifted`], §12.4.7, §12.4.8, §12.15, §12.18): `noneInt + 1` is `int?`;
/// - a `??` over references or a non-primitive `T?` by §12.15 ([`coalesce_static_type`]).
fn expression_static_type(expr: &Expr, source: &str, frame: &FrameInfo, modules: &Modules) -> Option<ComPtr<ICorDebugType>> {
    match &expr.kind {
        ExprKind::Paren(inner) | ExprKind::Checked(inner) | ExprKind::Unchecked(inner) => {
            return expression_static_type(inner, source, frame, modules)
        }
        ExprKind::Lambda { .. } => return None,
        _ => {}
    }
    if let Some(ty) = chain_static_type(expr, source, frame, modules) {
        if conditional_spine(expr) && !is_reference(&ty) && nullable_underlying(&ty, modules).is_none() {
            return nullable_of(&ty, modules);
        }
        return Some(ty);
    }
    if let Some((ty, lifted)) = operator_static_type(expr, source, frame, modules) {
        if ty == CsType::Null {
            return None;
        }
        return inferred_type_of(&spelt_type(ty, lifted), modules);
    }
    if let ExprKind::Coalesce { left, right } = &expr.kind {
        return coalesce_static_type(left, right, source, frame, modules);
    }
    None
}

/// `System.Nullable<T>` over `ty`.
fn nullable_of(ty: &ComPtr<ICorDebugType>, modules: &Modules) -> Option<ComPtr<ICorDebugType>> {
    let (_, module, td) = modules.find_type("System.Nullable`1")?;
    let class = com_get!(module.raw, GetClassFromToken => ICorDebugClass, td).ok()?;
    instantiate::instantiate(&class, &[ty.clone()], modules).ok()
}

/// C#'s type for an operator over C# primitives and their `T?`: the lifted typer
/// ([`lambda_body_type_lifted`]) with every operand that is not a literal typed by
/// [`expression_static_type`]; then, for a shape the lifted typer does not take (a
/// conditional whose condition it cannot type), [`operator_type`]'s unlifted rules.
fn operator_static_type(expr: &Expr, source: &str, frame: &FrameInfo, modules: &Modules) -> Option<(CsType, bool)> {
    if !matches!(
        &expr.kind,
        ExprKind::Literal(_) | ExprKind::Unary { .. } | ExprKind::Binary { .. } | ExprKind::Conditional { .. } | ExprKind::Coalesce { .. } | ExprKind::Cast { .. }
    ) {
        return None;
    }
    let leaf = |e: &Expr| lifted_cs_type(&types::type_name(&expression_static_type(e, source, frame, modules)?, modules).ok()?);
    if let Some((ty, lifted, _)) = lambda_body_type_lifted(expr, &[], &leaf) {
        return Some((ty, lifted));
    }
    operator_type(expr, source, frame, modules).map(|(ty, _)| (ty, false))
}

/// C#'s type for an operator over primitives (§12.4.7's numeric promotion, by
/// `primitive::unary_type`/`binary_type`), with a constant where the operand is one, an
/// operand typed by its declaration ([`expression_static_type`]) otherwise.
fn operator_type(expr: &Expr, source: &str, frame: &FrameInfo, modules: &Modules) -> Option<(CsType, Option<CsValue>)> {
    let typed = |e: &Expr| operator_type(e, source, frame, modules);
    match &expr.kind {
        ExprKind::Paren(inner) | ExprKind::Checked(inner) | ExprKind::Unchecked(inner) => typed(inner),
        ExprKind::Literal(lit) => primitive::literal(lit).ok().map(|v| (v.ty(), Some(v))),
        ExprKind::Unary { op, operand } => {
            let (ty, constant) = typed(operand)?;
            Some((primitive::unary_type(*op, ty, constant.as_ref()).ok()?, None))
        }
        ExprKind::Binary { op, left, right } => {
            let (lt, lc) = typed(left)?;
            let (rt, rc) = typed(right)?;
            Some((primitive::binary_type(*op, lt, lc.as_ref(), rt, rc.as_ref()).ok()?, None))
        }
        ExprKind::Cast { ty, .. } => {
            let csharp_expr::ast::TypeRefKind::Predefined(keyword) = &ty.kind else { return None };
            if ty.nullable || !ty.array_ranks.is_empty() || ty.pointer_depth != 0 {
                return None;
            }
            Some((CsType::from_keyword(*keyword)?, None))
        }
        ExprKind::Conditional { when_true, when_false, .. } => {
            let (a, _) = typed(when_true)?;
            let (b, _) = typed(when_false)?;
            (a == b).then_some((a, None))
        }
        // `expression_static_type`'s own next step, not a leaf of this one.
        ExprKind::Coalesce { .. } => None,
        _ => {
            let ty = expression_static_type(expr, source, frame, modules)?;
            Some((cs_type(&types::type_name(&ty, modules).ok()?)?, None))
        }
    }
}

/// `a ?? b` by C# §12.15 where the lifted typer did not take it -- a reference `A`, or a `T?`
/// of a type that is no C# primitive: with `A0` the underlying type of a nullable `A`, the
/// result is `A0` where `b` converts to `A0`, else `A` where `b` converts to `A`, else `B`
/// where `a` converts to `B`. A conversion is identity, a reference conversion to a base or
/// an interface, a boxing one, or the `null` literal to a reference or nullable `A`. `None`
/// for anything else (a non-nullable value type `A` is CS0019).
fn coalesce_static_type(left: &Expr, right: &Expr, source: &str, frame: &FrameInfo, modules: &Modules) -> Option<ComPtr<ICorDebugType>> {
    let a = expression_static_type(left, source, frame, modules)?;
    let a0 = nullable_underlying(&a, modules);
    if !is_reference(&a) && a0.is_none() {
        return None;
    }
    if matches!(&unparenthesised_expr(right).kind, ExprKind::Literal(Literal::Null)) {
        return Some(a);
    }
    let b = expression_static_type(right, source, frame, modules)?;
    let name = |t: &ComPtr<ICorDebugType>| types::type_name(t, modules).ok();
    let converts = |from: &ComPtr<ICorDebugType>, to: &ComPtr<ICorDebugType>| {
        let Some(to) = name(to) else { return false };
        name(from).as_ref() == Some(&to) || if is_reference(from) { base_type_names_of_type(from, modules) } else { boxing_targets(from, modules) }.contains(&to)
    };
    if let Some(a0) = &a0 {
        if converts(&b, a0) {
            return Some(a0.clone());
        }
    }
    if converts(&b, &a) {
        return Some(a);
    }
    let from_a = a0.as_ref().unwrap_or(&a);
    converts(from_a, &b).then_some(b)
}

/// `expr` without its parentheses.
fn unparenthesised_expr(expr: &Expr) -> &Expr {
    match &expr.kind {
        ExprKind::Paren(inner) => unparenthesised_expr(inner),
        _ => expr,
    }
}

/// How a call names its receiver, for [`static_call_type`]: through a value (an instance
/// method, else an extension method), through a type (a static method), or bare inside the
/// frame's class (either).
#[derive(Clone, Copy, PartialEq, Eq)]
enum StaticCall {
    Instance,
    Static,
    Bare,
}

/// A chain's static type ([`expression_static_type`]'s chain half), its root by declarations
/// and every link after it by [`static_link_type`].
fn chain_static_type(expr: &Expr, source: &str, frame: &FrameInfo, modules: &Modules) -> Option<ComPtr<ICorDebugType>> {
    let mut links = Vec::new();
    let root = walk(expr, &mut links)?;
    links.reverse();
    let (mut ty, rest) = match &root {
        Root::Literal(lit) => {
            let value = primitive::literal(lit).ok()?;
            (instantiate::named_type(instantiate::framework_name(value.ty().name())?, modules).ok()?, &links[..])
        }
        // A cast's type is its target (2026-10-25).
        Root::Cast { ty, .. } => (instantiate::type_from_ast(ty, frame, modules).ok()?, &links[..]),
        // `(noneInt + 1).Value`, `((int?)null).Value`, `(child_null?.i_child).Value`: what the
        // parentheses hold, typed as a whole -- an operator's, a cast's or a `?.` group's own
        // (lifted) type -- then the members after them (2026-10-31).
        Root::Folded(inner) | Root::Group(inner) => (expression_static_type(inner, source, frame, modules)?, &links[..]),
        Root::Name { name, type_args } if type_args.is_empty() && name_declared_type(name, source, frame, modules).is_some() => {
            (name_declared_type(name, source, frame, modules)?, &links[..])
        }
        // `Calc1()`: a method of the frame's class or of one enclosing it.
        Root::BareCall { name, type_args, args, .. } => {
            // The nearest type that declares the name is the one C# binds in (§12.8.4).
            let enclosing = enclosing_types(frame, modules);
            let owner = enclosing.iter().find(|t| !candidates_on_type(t, name, modules).is_empty())?;
            (static_call_type(owner, StaticCall::Bare, name, type_args, args, source, frame, modules)?, &links[..])
        }
        // `int.Parse(s)`, `string.Empty.Length`: a keyword names one framework type.
        Root::Keyword(keyword) => {
            let owner = named_type_of(keyword, modules)?;
            let (first, rest) = links.split_first()?;
            (static_member_type(&owner, first, source, frame, modules)?, rest)
        }
        // `Type.Member...`, `Ns.Type.Member...`: a name no local, parameter or member of an
        // enclosing type answers, read as a type and then its static member.
        Root::Name { name, type_args } if type_args.is_empty() => {
            let mut names = vec![name.clone()];
            for link in &links {
                match link {
                    Link::Member { name, type_args, .. } if type_args.is_empty() => names.push(name.clone()),
                    Link::Call { name, .. } => {
                        names.push(name.clone());
                        break;
                    }
                    _ => break,
                }
            }
            let TypePrefix::Found { module, td, next } = super::type_prefix(&names, frame, modules).ok()? else { return None };
            let m = modules.get(module)?;
            // A generic type's statics need its arguments, written on the segments; not
            // worked out here.
            if !m.metadata.generic_param_names(td).unwrap_or_default().is_empty() || next == 0 || next > links.len() {
                return None;
            }
            let class = com_get!(m.raw, GetClassFromToken => ICorDebugClass, td).ok()?;
            let owner = instantiate::instantiate(&class, &[], modules).ok()?;
            (static_member_type(&owner, &links[next - 1], source, frame, modules)?, &links[next..])
        }
        _ => return None,
    };
    for link in rest {
        ty = static_link_type(&ty, link, source, frame, modules)?;
    }
    Some(ty)
}

/// A static member of `owner` named by `link`: a field's or a getter's declared type, or a
/// static call's return type ([`static_call_type`]).
fn static_member_type(owner: &ComPtr<ICorDebugType>, link: &Link, source: &str, frame: &FrameInfo, modules: &Modules) -> Option<ComPtr<ICorDebugType>> {
    match link {
        Link::Member { name, type_args, .. } if type_args.is_empty() => declared_member_type(owner, name, modules),
        Link::Call { name, type_args, args, .. } => static_call_type(owner, StaticCall::Static, name, type_args, args, source, frame, modules),
        _ => None,
    }
}

/// One link after a typed receiver: [`static_step`]'s answer for a member or an index, and
/// for a call [`static_call_type`]. `None` for a call that returns nothing (`void`), which has
/// no type for a throw to be declared as.
fn static_link_type(ty: &ComPtr<ICorDebugType>, link: &Link, source: &str, frame: &FrameInfo, modules: &Modules) -> Option<ComPtr<ICorDebugType>> {
    match link {
        Link::Call { name, type_args, args, .. } => static_call_type(ty, StaticCall::Instance, name, type_args, args, source, frame, modules),
        other => static_step(ty, other, source, frame, modules).ok().flatten(),
    }
}

/// The return type of a call by declarations alone, never by running it.
///
/// First the shortcut that needs no argument's type: where every overload of this arity
/// (with the type arguments written, if any) declares one return type that names none of the
/// method's own type parameters, that is the type whichever applies (`Array.FindIndex<T>(T[],
/// Predicate<T>)` is an `int`; `List<T>.Exists` a `bool`). Otherwise **the binder's own
/// overload resolution and type inference** ([`resolve_overload`], [`bind`]) over arguments
/// typed by their declarations ([`static_argument`]) -- the same code that binds the call for
/// evaluation, which reads only each argument's type, its bases and whether it is a constant,
/// and types a lambda by typing its body (`lambda_result_type`), never by running it -- and
/// the chosen method's return type under the type arguments it inferred:
/// `trips.ConvertAll(t => t.Next.Next)` is a `List<Linq.Trip>`, `roamers.Select(p =>
/// p.Home.City)` an `IEnumerable<string>` whose `Last()` is a `string`. Through a value, the
/// type's own methods first and then, where none applies, its extension methods with the
/// receiver as their first argument (§12.8.10.3), as the evaluation binds them. `None` where
/// an argument has no static type here, where resolution does not settle, and for `void`.
#[allow(clippy::too_many_arguments)]
fn static_call_type(
    owner: &ComPtr<ICorDebugType>,
    how: StaticCall,
    name: &str,
    type_args: &[TypeRef],
    args: &[Expr],
    source: &str,
    frame: &FrameInfo,
    modules: &Modules,
) -> Option<ComPtr<ICorDebugType>> {
    let classed = class_type(owner, modules).ok()?;
    let own: Vec<Candidate> = candidates_on_type(&classed, name, modules)
        .into_iter()
        .filter(|c| match how {
            StaticCall::Instance => !c.is_static,
            StaticCall::Static => c.is_static,
            StaticCall::Bare => true,
        })
        .collect();
    let mut explicit: Vec<(String, ComPtr<ICorDebugType>)> = Vec::with_capacity(type_args.len());
    for written in type_args {
        let built = instantiate::type_from_ast(written, frame, modules).ok()?;
        explicit.push((types::type_name(&built, modules).ok()?, built));
    }
    let method_inst: Vec<ComPtr<ICorDebugType>> = explicit.iter().map(|(_, t)| t.clone()).collect();
    let fitting: Vec<&Candidate> = own
        .iter()
        .filter(|c| c.shape.len() == args.len() && (type_args.is_empty() || c.method_arity == type_args.len()))
        .collect();
    if !fitting.is_empty() {
        match one_return_type(&fitting, &method_inst, "", name, args.len(), modules) {
            Ok(Some(ty)) => return Some(ty),
            Ok(None) => return None,
            // Overloads that disagree, or a return type naming a type parameter not written:
            // which one, and under what, is resolution's question.
            Err(_) => {}
        }
    }
    let typed: Vec<Arg> = args.iter().map(|a| static_argument(a, source, frame, modules)).collect::<Option<_>>()?;
    if !own.is_empty() {
        if let Ok(bound) = resolve_overload(&own, &explicit, &typed, name, "", modules) {
            return return_type(bound.candidate, &bound.method_args, modules).ok().flatten();
        }
    }
    if how != StaticCall::Instance {
        return None;
    }
    let extensions = extension_candidates(name, frame, modules);
    if extensions.is_empty() {
        return None;
    }
    let mut with_receiver = Vec::with_capacity(typed.len() + 1);
    with_receiver.push(static_type_arg(owner, modules));
    with_receiver.extend(typed);
    let bound = extensions.resolve(&explicit, &with_receiver, name, "", modules).ok()?;
    return_type(bound.candidate, &bound.method_args, modules).ok().flatten()
}

/// An argument as overload resolution sees it, **typed and not evaluated**: a lambda as the
/// lambda it is ([`Carried::Lambda`], typed by its body once its parameters are fixed), a
/// constant expression of literals by its value (which §10.2.11's constant conversions need:
/// `F(1)` reaches a `byte` parameter), and anything else by its static type
/// ([`expression_static_type`]) with what that type converts to. `None` where nothing types it.
fn static_argument(expr: &Expr, source: &str, frame: &FrameInfo, modules: &Modules) -> Option<Arg> {
    if let ExprKind::Lambda { parameters, body } = &expr.kind {
        return Some(Arg {
            type_name: "lambda expression".to_string(),
            assignable_to: Vec::new(),
            ty: None,
            value: Carried::Lambda(LambdaArg { parameters: parameters.iter().map(|p| p.name.clone()).collect(), body: (**body).clone() }),
            constant: false,
            declared: Declared::Unasked,
        });
    }
    if is_constant(expr) {
        if let Ok(operand) = fold::fold(expr, &mut fold::ConstantsOnly) {
            if !operand.lifted {
                return Some(computed_argument(operand.value, operand.constant, modules));
            }
        }
    }
    let ty = expression_static_type(expr, source, frame, modules)?;
    Some(static_type_arg(&ty, modules))
}

/// A static type as an argument: its name, and what it converts to -- its bases and
/// interfaces for a reference, its boxing targets for a value type ([`boxing_targets`]).
/// Its value is a typed placeholder that nothing in resolution reads.
fn static_type_arg(ty: &ComPtr<ICorDebugType>, modules: &Modules) -> Arg {
    let type_name = types::type_name(ty, modules).unwrap_or_default();
    let assignable_to = if is_reference(ty) { base_type_names_of_type(ty, modules) } else { boxing_targets(ty, modules) };
    Arg { type_name: type_name.clone(), assignable_to, ty: Some(ty.clone()), value: Carried::Typed { value: None, type_name }, constant: false, declared: Declared::Unasked }
}

/// [`declared_type`] for a chain whose root is already typed: `s.Price` from a lambda
/// parameter held as a `Spot` copy (2026-10-26) -- each member by its declaration, as
/// `declared_type` walks a local's. `None` where `expr` is not a chain rooted at `root_name`.
pub(super) fn declared_type_from(root_ty: &ComPtr<ICorDebugType>, root_name: &str, expr: &Expr, source: &str, frame: &FrameInfo, modules: &Modules) -> Option<ComPtr<ICorDebugType>> {
    let mut links = Vec::new();
    let root = walk(expr, &mut links)?;
    links.reverse();
    if !matches!(&root, Root::Name { name, type_args } if name == root_name && type_args.is_empty()) {
        return None;
    }
    let mut ty = root_ty.clone();
    for link in &links {
        ty = static_step(&ty, link, source, frame, modules).ok()??;
    }
    Some(ty)
}

/// The type a bare name is declared as ([`declared_type`]'s root): a local's or a parameter's
/// slot, `this`'s class, a field or property of an enclosing type by its declaration. `None`
/// for a lambda's parameter, a pseudo-variable, and anything not found.
fn name_declared_type(name: &str, source: &str, frame: &FrameInfo, modules: &Modules) -> Option<ComPtr<ICorDebugType>> {
    name_declared_type_among(name, &frames::locals(frame, modules).ok()?, source, frame, modules)
}

/// [`name_declared_type`] with the frame's locals (`frames::locals`) already read, for a
/// caller that reads them for itself as well.
fn name_declared_type_among(
    name: &str,
    locals: &[(String, ComPtr<ICorDebugValue>)],
    source: &str,
    frame: &FrameInfo,
    modules: &Modules,
) -> Option<ComPtr<ICorDebugType>> {
    if !super::LambdaScope::visible(source).iter().all(|a| a.name != name) {
        return None;
    }
    match locals.iter().find(|(n, _)| *n == name) {
        Some((n, v)) if n == "this" => Some(values::peel(v).ok()?.ty),
        // `$exception`, `$returnValue`: no signature declares them.
        Some((n, _)) if n.starts_with('$') => None,
        Some(_) => super::patterns::declared_slot_type(name, frame, modules),
        None => enclosing_types(frame, modules).iter().find_map(|t| declared_member_type(t, name, modules)),
    }
}

/// The C# primitive type of an expression typed rather than run, over operators, literals,
/// casts and conditionals ([`lambda_body_type_with`]'s subset), with `params` the names it
/// knows the types of and `leaf` typing anything else.
pub(super) fn expression_type(expr: &Expr, params: &[(String, CsType)], leaf: &dyn Fn(&Expr) -> Option<CsType>) -> Option<(CsType, Option<CsValue>)> {
    lambda_body_type_with(expr, params, leaf)
}

/// A Constant row's value (II.22.9), for an enum member's.
pub(super) fn constant_blob(et: u32, bytes: &[u8]) -> Option<CsValue> {
    constant_value(et, bytes)
}

/// The framework type a C# primitive's name denotes.
pub(super) fn named_type_public(spelt: &str, modules: &Modules) -> Option<ComPtr<ICorDebugType>> {
    named_type_of(spelt, modules)
}

// =========================================================================================
// Interpolated strings (C# §12.8.3)
// =========================================================================================

/// `$"text{hole,alignment:format}..."`: the literal text and each hole's text, in order.
///
/// **What a hole's text is.** The compiler lowers an interpolation to `String.Concat` when
/// every hole is a string and to a `DefaultInterpolatedStringHandler` otherwise, whose
/// `AppendFormatted<T>(value)` writes nothing for a null, the string for a string, and
/// otherwise the value's own formatting -- `ToString()` for an object, and for a number the
/// same text its `ToString()` gives. Neither lowering is run: the handler rents its buffer
/// from `ArrayPool<char>.Shared`, which is program state, and writing to it is a store the
/// interpreter refuses. So each hole is evaluated as an argument is and turned into text the
/// way this evaluator answers `hole.ToString()`: a primitive by `eval::intrinsic` (whose
/// recorded culture rule -- invariant, a named divergence under a culture that overrides the
/// number format -- carries over unchanged), an object or a struct by its `ToString`,
/// interpreted, with what that needs offered or made by the mode's rules.
///
/// **An alignment** (`{x,5}`, `{x,-5}`) is padding with spaces to that width, right-aligned
/// for a positive one -- no culture in it -- and C# requires a constant. **A format string**
/// (`{x:F2}`) is the value's `IFormattable.ToString(format, provider)` under the program's
/// current culture: refused by name, since CoreLib's number formatting is not interpreted
/// here; on a string, which is not `IFormattable`, the handler ignores it, and so does this.
pub(super) fn interpolate(parts: &[InterpolationPart], source: &str, frame: &FrameInfo, modules: &Modules) -> Result<String> {
    let mut out = String::new();
    for part in parts {
        let (expr, alignment, format) = match part {
            InterpolationPart::Text(text) => {
                out.push_str(text);
                continue;
            }
            InterpolationPart::Hole { expr, alignment, format } => (expr, alignment, format),
        };
        let quoted = expr.span.slice(source).unwrap_or_default();
        let arg = argument(expr, source, frame, modules).map_err(|e| match e {
            Error::Unsupported(m) if m.is_empty() => Error::Unsupported(format!("the hole '{quoted}' is not evaluated")),
            other => other,
        })?;
        let width = match alignment {
            Some(alignment) => Some(alignment_width(alignment, source)?),
            None => None,
        };
        let text = hole_text(arg, format.as_deref(), quoted, source, frame, modules)?;
        match width {
            Some(w) if w > 0 && text.chars().count() < w as usize => {
                out.push_str(&" ".repeat(w as usize - text.chars().count()));
                out.push_str(&text);
            }
            Some(w) if w < 0 && text.chars().count() < w.unsigned_abs() as usize => {
                out.push_str(&text);
                out.push_str(&" ".repeat(w.unsigned_abs() as usize - text.chars().count()));
            }
            _ => out.push_str(&text),
        }
    }
    Ok(out)
}

/// An alignment, which C# requires to be a constant `int` (CS0150 otherwise).
fn alignment_width(alignment: &Expr, source: &str) -> Result<i32> {
    match fold::fold(alignment, &mut fold::ConstantsOnly) {
        Ok(operand) => match primitive::convert(&operand.value, CsType::Int) {
            Ok(CsValue::Int(w)) if operand.constant => Ok(w),
            _ => Err(Error::Message("A constant value is expected".to_string())),
        },
        Err(_) => {
            let _ = source;
            Err(Error::Message("A constant value is expected".to_string()))
        }
    }
}

/// One hole's text: nothing for a null, a string as itself, a primitive as its `ToString()`,
/// anything else by its `ToString()` interpreted.
fn hole_text(arg: Arg, format: Option<&str>, quoted: &str, source: &str, frame: &FrameInfo, modules: &Modules) -> Result<String> {
    let refuse_format = |what: &str| {
        Error::Unsupported(format!(
            "the hole '{quoted}' is not evaluated: its format string ':{}' is applied by the {what}'s IFormattable.ToString under the program's current culture, and CoreLib's formatting is not interpreted here",
            format.unwrap_or_default()
        ))
    };
    let lead = format!("the hole '{quoted}' is not evaluated: ");
    match arg.value {
        Carried::Computed(CsValue::Null) => Ok(String::new()),
        Carried::Computed(CsValue::String(text)) => Ok(text),
        Carried::Computed(value) => {
            if format.is_some() {
                return Err(refuse_format(value.ty().name()));
            }
            super::intrinsic::primitive_to_string(&value).ok_or_else(|| Error::Unsupported(format!("{lead}its value has no text")))
        }
        Carried::Typed { value: None, .. } => Ok(String::new()),
        Carried::Typed { value: Some(value), .. } => {
            if format.is_some() {
                return Err(refuse_format(value.ty().name()));
            }
            super::intrinsic::primitive_to_string(&value).ok_or_else(|| Error::Unsupported(format!("{lead}its value has no text")))
        }
        Carried::Live(value) => {
            if values::is_null_reference(&value) {
                return Ok(String::new());
            }
            match super::primitive_of(&value, modules, frame) {
                Some(CsValue::String(text)) => return Ok(text),
                Some(CsValue::Null) => return Ok(String::new()),
                Some(cs) => {
                    if format.is_some() {
                        return Err(refuse_format(cs.ty().name()));
                    }
                    return super::intrinsic::primitive_to_string(&cs).ok_or_else(|| Error::Unsupported(format!("{lead}its value has no text")));
                }
                None => {}
            }
            if format.is_some() {
                return Err(refuse_format(&arg.type_name));
            }
            let peeled = values::peel(&value)?;
            let carried = call_on_type(&peeled.ty, Receiver::Instance(value.clone()), "ToString", &[], &[], quoted, source, frame, modules, None)?;
            carried_text(carried, &lead)
        }
        Carried::Copy(copy) => {
            if format.is_some() {
                return Err(refuse_format(&copy.type_name));
            }
            let ty = copy.ty.clone();
            let carried = call_on_type(&ty, Receiver::Copy(copy), "ToString", &[], &[], quoted, source, frame, modules, None)?;
            carried_text(carried, &lead)
        }
        Carried::Void => Err(Error::Message(format!("{lead}it returns no value, and a hole needs one"))),
        Carried::Lambda(_) => Err(Error::Message(LAMBDA_IS_NOT_A_VALUE.to_string())),
        Carried::Built { lead, type_name, .. } => Err(built_refusal(&lead, &type_name)),
    }
}

/// What a `ToString()` call handed back, as text.
fn carried_text(carried: Carried, lead: &str) -> Result<String> {
    match carried {
        Carried::Computed(CsValue::String(text)) => Ok(text),
        Carried::Computed(CsValue::Null) => Ok(String::new()),
        Carried::Live(v) if values::is_null_reference(&v) => Ok(String::new()),
        Carried::Live(v) => match values::string_text(&v) {
            Ok(Some(text)) => Ok(text),
            Ok(None) => Ok(String::new()),
            Err(e) => Err(Error::Unsupported(format!("{lead}its ToString() answered something that is not a string: {e}"))),
        },
        _ => Err(Error::Unsupported(format!("{lead}its ToString() answered something that is not a string"))),
    }
}

// =========================================================================================
// Running it
// =========================================================================================

///
/// `kept` is the chain walk's slot for an interpretation kept across links ([`Kept`]):
/// a call whose receiver (or extension receiver) is an object the previous link built runs in
/// that link's interpretation, on its heap; a call that builds an object hands its
/// interpretation back through the slot, for the next link. `None` from a caller with no
/// next link to hand one to, and a built result is then refused at once, as it always was.
#[allow(clippy::too_many_arguments)]
fn run_call<'a>(
    chosen: &Bound,
    receiver: CallThis,
    args: Vec<Arg>,
    lead: &str,
    source: &str,
    frame: &'a FrameInfo,
    modules: &'a Modules,
    mut kept: Option<&mut Option<Kept<'a>>>,
) -> Result<Carried> {
    let candidate = chosen.candidate;

    let (mut memory, mut interpreter) = match kept.as_mut().and_then(|slot| slot.take()) {
        // The interpretation that built the receiver: the same heap, and every id the heap's
        // objects carry still meaning what it meant.
        Some(Kept { mut memory, mut interpreter }) => {
            memory.next_call();
            interpreter.next_call();
            (memory, interpreter)
        }
        // `with_frame_info` is what lets a lambda body resolve the names that are *not* its
        // parameters against the frame the user is stopped at.
        None => (
            DebuggeeMemory::new(modules, Some(&frame.frame)).with_frame_info(frame),
            cil::Interpreter::new(cil::Budget::default()),
        ),
    };
    // §8 question 2's instantiation, from the receiver's type and the settled method
    // arguments, handed to the interpreter so `!0` and `!!0` inside the body mean what
    // the call meant. Empty for a non-generic call, which is most of them.
    let instantiation = memory.instantiation(&candidate.class_args, &chosen.method_args);
    let method = super::memory::method_id(candidate.module_idx, candidate.token);
    let mut values_in: Vec<cil::Value> = Vec::new();
    if !candidate.is_static {
        match receiver {
            CallThis::Live(receiver) => values_in.push(cil::Value::Obj(memory.intern(&receiver))),
            // An object the previous link built, in the interpretation that built it.
            CallThis::Built(value) => values_in.push(value),
            // A struct copy: the `&` a value type's own method takes, pinned; the value for a
            // method a reference type declares, which the `callvirt` boxes (`ToString` on a
            // struct that does not override it).
            CallThis::Copy(copy) => {
                let held = copy.held.as_ref().map_err(|why| Error::Unsupported(format!("{lead}its receiver, a copy of a '{}' the evaluation holds, cannot be read back: {why}", copy.type_name)))?;
                values_in.push(super::getter::copy_receiver(&mut memory, &mut interpreter, method, held).map_err(|e| Error::Unsupported(format!("{lead}{e}")))?);
            }
            // A primitive the evaluation holds: the `&` its own struct's method takes, pinned, as
            // a copy's is; the value for a method `object` declares, which the `callvirt` boxes.
            CallThis::Computed(value) => {
                let on_stack = match &value {
                    CsValue::Decimal(d) => memory.decimal_value(d).map_err(|e| Error::Unsupported(format!("{lead}{e}")))?,
                    other => cs_value_to_stack_public(other).ok_or_else(|| Error::Unsupported(format!("{lead}a '{}' receiver is not held on the interpreter's stack", other.ty().name())))?,
                };
                use cil::Memory as _;
                let by_reference = memory.takes_this_by_reference(method).map_err(|e| Error::Unsupported(format!("{lead}{e}")))?;
                values_in.push(if by_reference { cil::Value::ByRef(interpreter.pin(on_stack)) } else { on_stack });
            }
            CallThis::None => {
                return Err(Error::Message(format!(
                    "An object reference is required for the non-static field, method, or property '{}'",
                    candidate.declaring
                )));
            }
        }
    }
    // **The expanded form of a `params` parameter** (§12.6.4.2, §15.6.2.4; 2026-11-13): the
    // arguments past the fixed ones are each converted to the element type, as any argument
    // is to its parameter, and gathered into the collection the compiler would have built at
    // the call site -- in this call's interpretation, on its heap, like `new[] { .. }` written
    // in the expression (`EVALUATOR.md` section 8 question 8, stage 1: an object the
    // evaluation builds, consumed by the interpretation and never the program's).
    let gathers_from = match &chosen.form {
        Form::Expanded { fixed, .. } => *fixed,
        _ => usize::MAX,
    };
    let mut gathered = Vec::new();
    for (i, (mut arg, param)) in args.into_iter().zip(&chosen.params).enumerate() {
        if i < gathers_from {
            values_in.push(to_stack_boxed(arg, param, &mut memory, &mut interpreter, lead, source, modules)?);
            continue;
        }
        // A constant reaches a narrower element type by the constant conversion `conversion`
        // allowed (`Bytes(1, 2)` for `params byte[]`), converted here as an array
        // initialiser's element is ([`new_array`]).
        if let (true, Carried::Computed(v), Some(target)) = (arg.constant, &arg.value, cs_type(param)) {
            if let Ok(converted) = primitive::cast(target, v) {
                arg.value = Carried::Computed(converted);
            }
        }
        gathered.push(to_stack_boxed(arg, param, &mut memory, &mut interpreter, lead, source, modules)?);
    }
    if let Form::Expanded { element, collection, kind, .. } = &chosen.form {
        values_in.push(gathered_collection(gathered, element, collection, *kind, &mut memory, &mut interpreter, lead, modules)?);
    }

    // `invoke` rather than `run`: this must be exactly what a `callvirt` does, or an
    // overridden `ToString` would be answered by the base declaration the binder found and
    // `Object.ToString()` would never reach its intrinsic. `run` skips both.
    let outcome = interpreter.invoke(&mut memory, method, instantiation, values_in, !candidate.is_static);
    let carried = returned(outcome, &interpreter, &mut memory, chosen, lead, modules)?;
    if let Carried::Built { lead, type_name, .. } = &carried {
        match kept {
            Some(slot) => *slot = Some(Kept { memory, interpreter }),
            None => return Err(built_refusal(lead, type_name)),
        }
    }
    Ok(carried)
}

/// The collection a call in its expanded form hands its `params` parameter: `items`, already
/// converted to `element`, as the array the compiler would have built -- on the call's own
/// interpreter heap -- and for a `params ReadOnlySpan<T>` or `Span<T>` the span over that
/// array.
///
/// **The span is the one `T[]` converts to** (`ReadOnlySpan<T>.op_Implicit(T[])`, CoreLib's
/// own body, interpreted). The compiler gathers a span's arguments into an inline array on
/// the caller's stack where the runtime has them and into a heap array where it does not;
/// the callee is handed a span of the same elements either way, and nothing it can read says
/// which.
#[allow(clippy::too_many_arguments)]
fn gathered_collection(
    items: Vec<cil::Value>,
    element: &str,
    collection: &str,
    kind: ParamsKind,
    memory: &mut DebuggeeMemory<'_>,
    interpreter: &mut cil::Interpreter,
    lead: &str,
    modules: &Modules,
) -> Result<cil::Value> {
    let unsupported = |what: String| Error::Unsupported(format!("{lead}{what}"));
    let element_ty = inferred_type_of(element, modules)
        .ok_or_else(|| unsupported(format!("its 'params' arguments are gathered into a '{collection}', and '{element}' is not a type this evaluation builds an array of")))?;
    let module = modules.iter().next().map(|(_, m)| m).ok_or_else(|| Error::State("no module is loaded".into()))?;
    let array_ty = instantiate::composite(module, ELEMENT_TYPE_SZARRAY, 1, &element_ty)?;
    let (array_id, element_id) = (memory.type_id(&array_ty), memory.type_id(&element_ty));
    let array = interpreter
        .build_array(array_id, element_id, items)
        .ok_or_else(|| Error::Message(format!("{lead}the evaluation ran out of heap")))?;
    if kind == ParamsKind::Array {
        return Ok(array);
    }
    let not_made = || unsupported(format!("its 'params' arguments are gathered into a '{collection}', and the conversion of an array to that span was not found"));
    let span_ty = inferred_type_of(collection, modules).ok_or_else(not_made)?;
    let convert = candidates_on_type(&span_ty, "op_Implicit", modules)
        .into_iter()
        .find(|c| c.is_static && c.special_name && c.shape.len() == 1 && params_collection(&c.shape[0]).is_some_and(|(_, k)| k == ParamsKind::Array))
        .ok_or_else(not_made)?;
    let instantiation = memory.instantiation(&convert.class_args, &[]);
    let method = super::memory::method_id(convert.module_idx, convert.token);
    let span = match interpreter.invoke(memory, method, instantiation, vec![array], false) {
        Ok(Some(span)) => span,
        Ok(None) => return Err(not_made()),
        Err(e) => return Err(unsupported(format!("its 'params' arguments are gathered into a '{collection}', and the span over them was not made: {e}"))),
    };
    // The conversion was a top-level call of its own; the call it was for starts as any does.
    memory.next_call();
    interpreter.next_call();
    Ok(span)
}

/// What an interpreted call handed back, as the walk carries it: a refusal for an object
/// the interpretation built, else the value read at the type the signature declares.
fn returned(
    outcome: std::result::Result<Option<cil::Value>, cil::ExecError<super::memory::MemoryError>>,
    interpreter: &cil::Interpreter,
    memory: &mut DebuggeeMemory<'_>,
    chosen: &Bound,
    lead: &str,
    modules: &Modules,
) -> Result<Carried> {
    let candidate = chosen.candidate;
    let module = modules
        .get(candidate.module_idx)
        .ok_or_else(|| Error::State("module went away".into()))?;
    let value = match outcome {
        Ok(Some(value)) => value,
        Ok(None) => return Ok(Carried::Void),
        Err(cil::ExecError::Thrown { exception, type_name }) => {
            let what = type_name.clone().unwrap_or_else(|| "an exception".into());
            return Err(super::interpreter_threw(memory, interpreter, exception, type_name, format!("{lead}the call threw {what}"), modules));
        }
        Err(cil::ExecError::Budget(what)) => {
            return Err(Error::Message(format!("{lead}the call ran out of {what}")));
        }
        Err(other) => return Err(Error::Unsupported(format!("{lead}{other}"))),
    };
    // `EVALUATOR.md` §8 question 8: an object the interpreter built is an intermediate and
    // never the answer -- it exists nowhere in the program, and expanding it would show
    // fields the program never wrote. Refused by the type it would have had to build.
    // A box has no identity a reader could observe, so a boxed result is shown as its value.
    // Since 2026-10-24 it is handed on as `Carried::Built`, for a next link to run on in
    // the same interpretation; the caller refuses it where nothing follows.
    let boxed_as = boxed_type_name(interpreter, memory, &value);
    let value = interpreter.box_contents(&value).unwrap_or(value);
    if let Some(ty) = interpreter.built_type(&value) {
        use cil::Memory;
        let type_name = memory.describe_type(ty);
        let live = memory.live_type(ty).map_err(|e| Error::Unsupported(format!("{lead}{e}")))?;
        return Ok(Carried::Built { value, ty: live, type_name, lead: lead.to_string() });
    }

    // Read back at the type the *signature* declares, not at the stack type: III.1.1
    // widens `bool`, `byte` and `char` all to int32, and only the signature says which.
    // A `T` return is read at what `T` is here, which is the same substitution the
    // parameters had. **A box is read at its own type**: a method declared to return
    // `object` (`Array.GetValue`, `IEnumerator.Current`) hands back a box, and the
    // signature's `object` says nothing about the `int` inside it (2026-10-25).
    if types::returns_void(&candidate.signature) {
        return Ok(Carried::Void);
    }
    let declared = boxed_as.unwrap_or_else(|| {
        types::method_return_type_name(&module.metadata, &candidate.signature, &candidate.class_names, &chosen.method_names)
    });
    Ok(match value {
        cil::Value::Obj(r) => match memory.value_of(r) {
            Some(live) => Carried::Live(live.clone()),
            // A null reference is a null of the type the signature declares, as C# types the
            // call (2026-10-31; it read `object`, the null literal's rendering, where
            // `people.Find(p => p.Age > 100)` is a null `Linq.Person`). `object` is itself.
            None if declared != "object" && !declared.contains("!!") && cs_type(&declared).is_none_or(|t| t == CsType::String) => {
                Carried::Typed { value: None, type_name: declared }
            }
            None => Carried::Computed(CsValue::Null),
        },
        cil::Value::Str(text) => Carried::Computed(CsValue::String(text)),
        other => {
            if let Some(cs) = cs_type(&declared).and_then(|t| super::intrinsic::as_primitive(t, &other)) {
                Carried::Computed(cs)
            } else if let Some(d) = memory.decimal_of(&other) {
                Carried::Computed(CsValue::Decimal(d))
            } else if let Some(text) = super::getter::enum_return_text(module, &candidate.signature, &other, modules) {
                // An enum, by name: it has no `CsValue`, so the chain ends here, shown.
                return Err(Error::Synthetic { value: text, type_name: declared });
            } else if let Some(copy) = memory.struct_copy(&other).map_err(|e| Error::Unsupported(format!("{lead}{e}")))? {
                Carried::Copy(copy)
            } else {
                return Err(Error::Unsupported(format!(
                    "{lead}it returns a '{declared}', which is not rendered yet"
                )));
            }
        }
    })
}

/// The C# name of the type a box this interpretation made holds -- `int` for the box
/// `Array.GetValue` returns -- or `None` where `value` is not such a box. What the box holds
/// is read at this type rather than at the `object` a signature declares.
fn boxed_type_name(interpreter: &cil::Interpreter, memory: &mut DebuggeeMemory<'_>, value: &cil::Value) -> Option<String> {
    use cil::Memory;
    interpreter.box_contents(value)?;
    Some(memory.describe_type(interpreter.built_type(value)?))
}

/// One argument, converted to the parameter's type and put on the interpreter's stack.
///
/// **The conversion happens here rather than inside the callee**, because C# applies it at
/// the call site: `Calc2(float,float,float)` called with `1` receives a `float`, and
/// pushing an int32 would have the body's `mul` read two different stack types and refuse.
fn to_stack(arg: Arg, param: &str, memory: &mut DebuggeeMemory<'_>, lead: &str, source: &str) -> Result<cil::Value> {
    // A parameter declared `U?` of a C# primitive `U`, reached by a value the evaluation has
    // as a `T` or a `T?` (2026-10-26): the implicit nullable conversion (§10.6.1) wraps it in
    // the `Nullable<U>` the callee reads, its value converted to `U`, or none. A `Nullable<T>`
    // the program holds is already that struct, and goes on as it is.
    if let Some(inner) = param.strip_suffix('?').and_then(cs_type).filter(|t| !matches!(t, CsType::String | CsType::Null)) {
        let held: Option<Option<CsValue>> = match &arg.value {
            Carried::Computed(CsValue::Null) | Carried::Typed { value: None, .. } => Some(None),
            Carried::Computed(v) | Carried::Typed { value: Some(v), .. } => Some(Some(v.clone())),
            _ => None,
        };
        if let Some(held) = held {
            let nullable = inferred_type_of(param, memory.modules())
                .ok_or_else(|| Error::Unsupported(format!("{lead}the type '{param}' is not loaded")))?;
            let value = match held {
                None => None,
                Some(v) => {
                    let v = primitive::convert(&v, inner).map_err(|e| Error::Message(format!("{lead}{}", e.message())))?;
                    Some(match &v {
                        CsValue::Decimal(d) => memory.decimal_value(d).map_err(|e| Error::Unsupported(format!("{lead}{e}")))?,
                        _ => cs_value_to_stack(&v).ok_or_else(|| Error::Unsupported(format!("{lead}a '{param}' argument is not put on the interpreter's stack")))?,
                    })
                }
            };
            return memory.nullable_value(&nullable, value).map_err(|e| Error::Unsupported(format!("{lead}{e}")));
        }
    }
    let from = cs_type(&arg.type_name);
    match arg.value {
        Carried::Live(value) => {
            let stack = memory
                .to_stack(&value)
                .map_err(|e| Error::Unsupported(format!("{lead}{e}")))?;
            // A C# primitive reaching a parameter of another primitive type: the implicit
            // numeric conversion the compiler emits at the call site (`conv.i8`, `conv.u8`,
            // `conv.r8`, `decimal`'s `op_Implicit`), applied here as to a computed argument.
            // Until 2026-11-02 the stack was trusted to widen, which it does only within
            // int32: `Math.Max(vl, vi)` handed `Max(long, long)` an int32 and the interpreter
            // refused to compare it with an int64, and `Math.Max(vi, vm)` handed `Max(decimal,
            // decimal)` an int32 for a decimal (the compiler sweep's `calls` set).
            if let (Some(from), Some(to)) = (from, cs_type(param)) {
                if from != to && !matches!(from, CsType::String | CsType::Null | CsType::Bool) && !matches!(to, CsType::String | CsType::Null | CsType::Bool) {
                    if let Some(cs) = super::intrinsic::as_primitive(from, &stack) {
                        let converted = primitive::convert(&cs, to).map_err(|e| Error::Message(format!("{lead}{}", e.message())))?;
                        return match &converted {
                            CsValue::Decimal(d) => memory.decimal_value(d).map_err(|e| Error::Unsupported(format!("{lead}{e}"))),
                            other => cs_value_to_stack(other).ok_or_else(|| Error::Unsupported(format!("{lead}a '{param}' argument is not put on the interpreter's stack"))),
                        };
                    }
                }
            }
            Ok(match (cs_type(param), &stack) {
                (Some(CsType::Float | CsType::Double), cil::Value::I32(v)) => cil::Value::F(f64::from(*v)),
                (Some(CsType::Float | CsType::Double), cil::Value::I64(v)) => cil::Value::F(*v as f64),
                _ => stack,
            })
        }
        Carried::Computed(value) => {
            let value = match cs_type(param) {
                // The `null` literal reaches `string` as itself, as `applicable` already
                // decided; the primitive conversions know `string` only as a value to
                // convert *from*, and refused `string.IsNullOrEmpty(null)` here.
                Some(CsType::String) if matches!(value, CsValue::Null) => value,
                Some(target) => primitive::convert(&value, target)
                    .map_err(|e| Error::Message(format!("{lead}{}", e.message())))?,
                None => value,
            };
            match &value {
                // A decimal is a 16-byte struct: it goes on the stack as the copy the
                // debuggee's own `decimal` fields spell (`EVALUATOR.md` §8 question 1).
                CsValue::Decimal(d) => memory.decimal_value(d).map_err(|e| Error::Unsupported(format!("{lead}{e}"))),
                _ => cs_value_to_stack(&value).ok_or_else(|| {
                    Error::Unsupported(format!(
                        "{lead}a '{}' argument is a struct, and a struct on the interpreter's stack is not built",
                        value.ty().name()
                    ))
                }),
            }
        }
        Carried::Lambda(lambda) => {
            let signature = delegate_signature(param, memory.modules());
            // A body C# types as a `T?` that its delegate's return does not take is the
            // compiler's CS0029/CS0266 (2026-10-31): `maybes.Where(m => m)`, checked against
            // the .NET 10 compiler. Typed, never run; any other body is as before.
            if let Some((inputs, output)) = &signature {
                if let Some(body) = lambda_parameters(&lambda.parameters, inputs, |i| i.to_string(), memory.modules())
                    .and_then(|typed| lambda_result_type(&lambda.body, &typed, memory.modules()))
                {
                    if let Some(sentence) = lifted_return_mismatch(&body, output, memory.modules()) {
                        return Err(Error::Message(sentence));
                    }
                }
            }
            Ok(cil::Value::Lambda(memory.register_lambda(super::memory::LambdaBinding {
                parameters: lambda.parameters,
                body: lambda.body,
                source: source.to_string(),
                returns: signature.map(|(_, output)| output),
            })))
        }
        Carried::Void => Err(Error::Message(format!(
            "{lead}an expression that returns no value cannot be an argument"
        ))),
        // A null of a class a null-conditional access answered is a null reference; a lifted
        // `T?` is a `Nullable<T>`, a struct the interpreter's stack is not handed.
        Carried::Typed { value: None, type_name } if !type_name.ends_with('?') => Ok(cil::Value::Obj(cil::Ref::NULL)),
        // A value a cast boxed: the value, which `to_stack_boxed` boxes again.
        Carried::Typed { value: Some(v), type_name } if !type_name.ends_with('?') => cs_value_to_stack(&v).ok_or_else(|| {
            Error::Unsupported(format!("{lead}a '{type_name}' argument holding a '{}' is not put on the interpreter's stack", v.ty().name()))
        }),
        Carried::Typed { type_name, .. } => Err(Error::Unsupported(format!(
            "{lead}a '{type_name}' argument is a struct, and a struct on the interpreter's stack is not built"
        ))),
        // An object the previous link built, as the extension receiver of the next: it is
        // passed only in the interpretation that built it (`run_call`'s `kept`).
        Carried::Built { value, .. } => Ok(value),
        // A struct copy the evaluation holds: the struct it was, in this interpretation.
        Carried::Copy(copy) => match &copy.held {
            Ok(held) => memory.import(held).map_err(|e| Error::Unsupported(format!("{lead}{e}"))),
            Err(why) => Err(Error::Unsupported(format!("{lead}its argument, a copy of a '{}' the evaluation holds, cannot be read back: {why}", copy.type_name))),
        },
    }
}

/// A C# value as the CLR's evaluation stack holds it (III.1.1.1).
/// The same, for `eval::memory`'s `invoke_delegate`: a lambda's answer on its way back to
/// the interpreted body that called it.
pub(super) fn cs_value_to_stack_public(value: &CsValue) -> Option<cil::Value> {
    cs_value_to_stack(value)
}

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
            Root::Name { name, type_args } if type_args.is_empty() => format!("name {name}"),
            Root::Name { name, type_args } => format!("generic name {name}<{}>", type_args.len()),
            Root::Keyword(k) => format!("keyword {k}"),
            Root::Literal(_) => "literal".to_string(),
            Root::BareCall { name, type_args, .. } if type_args.is_empty() => format!("bare call {name}"),
            Root::BareCall { name, type_args, .. } => format!("bare call {name}<{}>", type_args.len()),
            Root::Group(_) => "group".to_string(),
            Root::NewArray(_) => "new array".to_string(),
            Root::Refused(_) => "refused".to_string(),
            Root::Tuple(_) => "tuple".to_string(),
            Root::Cast { .. } => "cast".to_string(),
            Root::Folded(_) => "folded".to_string(),
        };
        Some((root, chain.links.len()))
    }

    /// A cast the fold does not take roots a chain (2026-10-25): a target that is not a C#
    /// primitive, with or without links, and `string` only with something after it. A cast to
    /// a number, or a bare `(string)x`, stays the fold's.
    #[test]
    fn a_cast_to_a_type_the_fold_does_not_take_roots_a_chain() {
        assert_eq!(shape("(object)5"), Some(("cast".into(), 0)));
        assert_eq!(shape("((System.Collections.IEnumerable)numbers).GetEnumerator()"), Some(("cast".into(), 1)));
        assert_eq!(shape("((string)o).Length"), Some(("cast".into(), 1)));
        assert_eq!(shape("(string)o"), None);
        assert_eq!(shape("(int)x"), None);
        // With something after it, a cast to a primitive or its `T?` is the fold's value,
        // walked on (`Root::Folded`, 2026-10-31; it was no chain at all).
        assert_eq!(shape("((int)x).ToString()"), Some(("folded".into(), 1)));
        assert_eq!(shape("((int?)x).HasValue"), Some(("folded".into(), 1)));
        assert_eq!(shape("(int?)x"), None);
    }

    /// A parenthesised operator with something after it is the fold's value, walked on
    /// (2026-10-31): `(someInt + 1).HasValue`. Without the parentheses' link it is the fold's
    /// alone; a null-conditional chain in parentheses stays a group.
    #[test]
    fn a_parenthesised_operator_with_a_member_after_it_is_folded_then_walked() {
        assert_eq!(shape("(a + 1).HasValue"), Some(("folded".into(), 1)));
        assert_eq!(shape("(-a).Value.CompareTo(5)"), Some(("folded".into(), 2)));
        assert_eq!(shape("(a ?? 3).ToString()"), Some(("folded".into(), 1)));
        assert_eq!(shape("(c ? a : b).HasValue"), Some(("folded".into(), 1)));
        assert_eq!(shape("a + 1"), None);
        assert_eq!(shape("(a?.b).c"), Some(("group".into(), 1)));
    }

    /// A null-conditional chain is this walk's with no call in it (Phase 1 refuses `?.` on
    /// its shape), and parentheses end what it short-circuits: `(a?.b).c` is a chain of its
    /// own with `.c` after it, while `(a?.b)` alone and `(a.b).c` are read straight through.
    #[test]
    fn a_null_conditional_chain_is_this_walks_and_a_parenthesis_ends_it() {
        assert_eq!(shape("a?.b"), Some(("name a".into(), 1)));
        assert_eq!(shape("a?.b.c"), Some(("name a".into(), 2)));
        assert_eq!(shape("a?[0]"), Some(("name a".into(), 1)));
        assert_eq!(shape("a?[0].b?.c"), Some(("name a".into(), 3)));
        assert_eq!(shape("(a?.b).c"), Some(("group".into(), 1)));
        assert_eq!(shape("(a?.b)"), Some(("name a".into(), 1)));
        assert_eq!(shape("(a.b).c"), None);
    }

    /// A predefined type keyword roots a chain of its own, with or without a call: it
    /// names a framework type, which only this walk resolves (2026-10-04).
    #[test]
    fn a_type_keyword_roots_a_chain_with_or_without_a_call() {
        assert_eq!(shape("string.IsNullOrEmpty(s)"), Some(("keyword string".into(), 1)));
        assert_eq!(shape("object.ReferenceEquals(a, b)"), Some(("keyword object".into(), 1)));
        assert_eq!(shape("string.Empty"), Some(("keyword string".into(), 1)));
        assert_eq!(shape("int.MaxValue"), Some(("keyword int".into(), 1)));
        assert_eq!(shape("string.Empty.Length"), Some(("keyword string".into(), 2)));
        // A qualified framework name is a plain name until the binder looks it up.
        assert_eq!(shape("System.Math.Max(a, b)"), Some(("name System".into(), 2)));
    }

    #[test]
    fn constants_read_as_their_element_type() {
        assert_eq!(constant_value(ELEMENT_TYPE_I4, &i32::MAX.to_le_bytes()), Some(CsValue::Int(i32::MAX)));
        assert_eq!(constant_value(ELEMENT_TYPE_I8, &i64::MIN.to_le_bytes()), Some(CsValue::Long(i64::MIN)));
        assert_eq!(constant_value(ELEMENT_TYPE_R8, &f64::EPSILON.to_le_bytes()), Some(CsValue::Double(f64::EPSILON)));
        assert_eq!(constant_value(ELEMENT_TYPE_CHAR, &0xFFFFu16.to_le_bytes()), Some(CsValue::Char(0xFFFF)));
        assert_eq!(constant_value(ELEMENT_TYPE_STRING, &[b'h', 0, b'i', 0]), Some(CsValue::String("hi".into())));
        assert_eq!(constant_value(ELEMENT_TYPE_I4, &[1, 2]), None, "a short blob is not a value");
        assert_eq!(constant_value(ELEMENT_TYPE_CLASS, &[0, 0, 0, 0]), None, "a null constant is not answered");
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

    /// M3b: a generic name is a type, and only a type, so a chain that has one is this
    /// walk's even with no call in it -- `TestGeneric<int, string>.static_i1` is a static
    /// read that needs the type built and nothing else.
    #[test]
    fn a_generic_name_or_a_generic_call_is_this_walks_business() {
        assert_eq!(shape("TestGeneric<int, string>.static_i1"), Some(("generic name TestGeneric<2>".into(), 1)));
        assert_eq!(shape("test2<int>(10)"), Some(("bare call test2<1>".into(), 0)));
        assert_eq!(shape("ttt.test2<MY>(my)"), Some(("name ttt".into(), 1)));
        assert_eq!(shape("TestNested<int,string>.Nested<char,bool>.static_test1('a')"), Some(("generic name TestNested<2>".into(), 2)));
    }

    /// A call inside a lambda body is rebound to the parameter's live value only when the
    /// chain hangs off that very name. A literal root, a bare call and a generic name are
    /// not a parameter however the lambda spells its parameters, and rebinding one would
    /// hand the wrong receiver to a method that then answers confidently.
    #[test]
    fn a_call_is_rebound_to_a_lambda_parameter_only_when_it_is_the_root() {
        let rooted = |text: &str, name: &str| {
            let parsed = parse(text);
            chain_of(parsed.expr.as_ref().unwrap()).map(|chain| rooted_at(&chain, name))
        };
        assert_eq!(rooted("p.Name.StartsWith('B')", "p"), Some(true));
        assert_eq!(rooted("p.Home.City.StartsWith('L')", "p"), Some(true));
        assert_eq!(rooted("p.IsOlderThan(30)", "p"), Some(true));
        assert_eq!(rooted("p.Age.ToString()", "p"), Some(true));
        assert_eq!(rooted("(p).Age.ToString()", "p"), Some(true));
        assert_eq!(rooted("p.Name.StartsWith('B')", "q"), Some(false));
        assert_eq!(rooted("q.Name.StartsWith('B')", "p"), Some(false));
        assert_eq!(rooted("Calc()", "p"), Some(false));
        assert_eq!(rooted("7.ToString()", "p"), Some(false));
        assert_eq!(rooted("\"p\".ToString()", "p"), Some(false));
        assert_eq!(rooted("p<int>.M()", "p"), Some(false));
        // Not this walk's shape at all: no call, no generic name, no index expression.
        assert_eq!(rooted("p.Name", "p"), None);
        // A null-conditional chain is this walk's since 2026-10-24, and roots like any.
        assert_eq!(rooted("p?.Name", "p"), Some(true));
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

    /// Output type inference types a lambda body without running it: C#'s promotion rules,
    /// §10.2.11's constant conversion, and a refusal (`None`) for anything outside the subset.
    #[test]
    fn a_lambda_body_is_typed_by_csharps_rules_and_never_run() {
        let ty = |text: &str, params: &[(&str, CsType)]| {
            let params: Vec<(String, CsType)> = params.iter().map(|(n, t)| (n.to_string(), *t)).collect();
            lambda_body_type(parse(text).expr.as_ref().unwrap(), &params).map(|(t, _)| t)
        };
        let n = [("n", CsType::Int)];
        assert_eq!(ty("n * 2", &n), Some(CsType::Int));
        assert_eq!(ty("n", &n), Some(CsType::Int));
        assert_eq!(ty("n * 2L", &n), Some(CsType::Long));
        assert_eq!(ty("n / 2.0", &n), Some(CsType::Double));
        // Division by the parameter is typed, not evaluated: a sample run would throw here.
        assert_eq!(ty("10 / n", &n), Some(CsType::Int));
        // §10.2.11: the constant fits `uint`, so the sum stays `uint`; a variable `int` does
        // not, and `uint + int` is `long`.
        assert_eq!(ty("u + 1", &[("u", CsType::UInt)]), Some(CsType::UInt));
        assert_eq!(ty("u + n", &[("u", CsType::UInt), ("n", CsType::Int)]), Some(CsType::Long));
        assert_eq!(ty("-u", &[("u", CsType::UInt)]), Some(CsType::Long));
        assert_eq!(ty("n > 3", &n), Some(CsType::Bool));
        // Both branches decide the type, not the one a sample would have taken.
        assert_eq!(ty("n > 0 ? 1 : 2L", &n), Some(CsType::Long));
        assert_eq!(ty("(long)n", &n), Some(CsType::Long));
        assert_eq!(ty("s.Length", &[("s", CsType::String)]), Some(CsType::Int));
        assert_eq!(ty("\"x\" + n", &n), Some(CsType::String));
        // Outside the subset: refused, which leaves the type parameter unfixed (CS0411).
        assert_eq!(ty("n.ToString()", &n), None);
        assert_eq!(ty("other * 2", &n), None);
    }

    /// `!!1` is fixed and `!!10` is not, so `!!10` must survive intact rather than become
    /// `int0` -- the bug a plain string replace would have.
    #[test]
    fn substitution_replaces_whole_placeholders_only() {
        let mut inferred: Vec<Option<(String, ())>> = vec![None; 11];
        inferred[1] = Some(("int".to_string(), ()));
        assert_eq!(substitute("Func<!!1, !!10>", &inferred), "Func<int, !!10>");
        assert_eq!(placeholders("Func<!!1, !!10>"), vec![1, 10]);
        assert_eq!(unfixed("Func<!!1, !!10>", &inferred), vec![10]);
    }

    /// §12.6.3.10: `T[]` against an array of the same rank infers from the element type, the
    /// outermost rank first; another rank, or no array at all, infers nothing (2026-10-26,
    /// `Array.FindIndex(prices, p => p > 2)` was CS0411).
    #[test]
    fn an_array_parameter_infers_from_an_array_of_the_same_rank() {
        let infer = |pattern: &str, concrete: &str| {
            let mut out = Vec::new();
            unify(pattern, concrete, &mut out).then_some(out)
        };
        assert_eq!(infer("!!0[]", "decimal[]"), Some(vec![(0, "decimal".to_string())]));
        assert_eq!(infer("!!0[]", "int?[]"), Some(vec![(0, "int?".to_string())]));
        assert_eq!(infer("!!0[]", "int[][]"), Some(vec![(0, "int[]".to_string())]));
        assert_eq!(infer("!!0[][]", "int[][]"), Some(vec![(0, "int".to_string())]));
        assert_eq!(infer("!!0[,]", "int[,]"), Some(vec![(0, "int".to_string())]));
        assert_eq!(infer("List<!!0>[]", "List<string>[]"), Some(vec![(0, "string".to_string())]));
        assert_eq!(infer("!!0[]", "int[,]"), None);
        assert_eq!(infer("!!0[,]", "int[]"), None);
        assert_eq!(infer("!!0[]", "List<int>"), None);
        assert_eq!(split_array("Dictionary<int, string[]>"), None);
        assert_eq!(split_array("[]"), None);
    }

    /// The placeholder a method's own type parameter renders as has to be something no
    /// C# type can be spelt as, or inference could bind a user's `M0` to itself.
    #[test]
    fn a_method_type_parameter_placeholder_is_not_a_spellable_type() {
        assert_eq!(method_placeholders(2), vec!["!!0", "!!1"]);
        assert!(method_placeholders(0).is_empty());
    }

    #[test]
    fn a_declared_type_is_more_specific_than_a_type_parameter_and_it_composes() {
        // C# 12.6.4.3: `Max<TSource>(…, Func<TSource, int>)` beats
        // `Max<TSource, TResult>(…, Func<TSource, TResult>)` once TResult is inferred as
        // int and the two *bound* shapes are identical -- the declared shapes are not.
        assert_eq!(specificity("int", "!!1"), Ordering::Less);
        assert_eq!(specificity("!!1", "int"), Ordering::Greater);
        assert_eq!(specificity("!!0", "!!1"), Ordering::Equal);
        assert_eq!(specificity("System.Func<!!0, int>", "System.Func<!!0, !!1>"), Ordering::Less);
        assert_eq!(specificity("System.Func<!!0, !!1>", "System.Func<!!0, int>"), Ordering::Greater);
        assert_eq!(specificity("System.Func<!!0, int>", "System.Func<!!0, int>"), Ordering::Equal);
        // More specific in one argument and less in another is neither.
        assert_eq!(specificity("System.Func<int, !!1>", "System.Func<!!0, int>"), Ordering::Equal);
        // Different constructed types are not compared, so they stay a tie.
        assert_eq!(specificity("System.Func<int>", "System.Action<int>"), Ordering::Equal);
    }

    #[test]
    fn better_conversion_target_between_delegate_return_types_understands_nullable() {
        // C# 12.6.4.7 on the return types `Enumerable.Max` declares for a selector: from an
        // inferred `int`, `int` is the identity; among the rest `int?` and `long` are each
        // reachable, and neither converts to the other, so they stay tied with each other.
        assert!(implicit_between("int", "int?"));
        assert!(!implicit_between("int?", "int"));
        assert!(implicit_between("int", "long"));
        assert!(!implicit_between("long", "int"));
        assert!(implicit_between("int", "long?"));
        assert!(implicit_between("int?", "long?"));
        assert!(!implicit_between("long?", "int?"));
        assert!(!implicit_between("int?", "long"));
        // Outside the primitive vocabulary nothing is claimed.
        assert!(!implicit_between("string", "object"));
    }
}
