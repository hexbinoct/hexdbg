//! What the parser is for: the shapes C# is ambiguous about.
//!
//! Every test here states a tree in one line through `shape`, a compact s-expression
//! rendering of the AST. The point is that a precedence or associativity mistake is
//! invisible in prose and obvious as `(+ 1 (* 2 3))`.
//!
//! The corpus test next door (`corpus.rs`) is the differential one, against Roslyn. These
//! are the readings worth pinning by hand, because each is a decision the parser makes
//! rather than a rule it follows.

use csharp_expr::ast::*;
use csharp_expr::diagnostic::DiagnosticKind;
use csharp_expr::parse;

fn ok(text: &str) -> Expr {
    let parsed = parse(text);
    assert!(
        parsed.diagnostics.is_empty(),
        "{text:?} did not parse cleanly: {:?}",
        parsed.diagnostics.iter().map(|d| &d.message).collect::<Vec<_>>()
    );
    parsed.expr.unwrap_or_else(|| panic!("{text:?} produced no expression"))
}

/// A compact rendering, so a test can state the shape it expects in one line.
fn shape(expr: &Expr) -> String {
    match &expr.kind {
        ExprKind::Literal(Literal::Int { value, .. }) => value.to_string(),
        ExprKind::Literal(Literal::Bool(v)) => v.to_string(),
        ExprKind::Literal(Literal::Null) => "null".into(),
        ExprKind::Literal(Literal::String(v)) => format!("{v:?}"),
        ExprKind::Literal(Literal::Char(v)) => format!("'{v}'"),
        ExprKind::Literal(Literal::Real { value, .. }) => value.to_string(),
        ExprKind::Literal(Literal::Decimal(t)) => format!("{t}m"),
        ExprKind::Ident { name, type_args } if type_args.is_empty() => name.clone(),
        ExprKind::Ident { name, type_args } => {
            format!("{name}<{}>", type_args.iter().map(type_shape).collect::<Vec<_>>().join(","))
        }
        ExprKind::PseudoVar(name) => name.clone(),
        ExprKind::This => "this".into(),
        ExprKind::Base => "base".into(),
        ExprKind::PredefinedType(kw) => kw.text().into(),
        ExprKind::Member { receiver, name, type_args, null_conditional } => {
            let dot = if *null_conditional { "?." } else { "." };
            let args = if type_args.is_empty() {
                String::new()
            } else {
                format!("<{}>", type_args.iter().map(type_shape).collect::<Vec<_>>().join(","))
            };
            format!("({dot} {} {name}{args})", shape(receiver))
        }
        ExprKind::Invoke { callee, args } => {
            let args: Vec<_> = args.iter().map(|a| shape(&a.value)).collect();
            let gap = if args.is_empty() { "" } else { " " };
            format!("(call {}{gap}{})", shape(callee), args.join(" "))
        }
        ExprKind::Index { receiver, args, null_conditional } => {
            let bracket = if *null_conditional { "?[]" } else { "[]" };
            let args: Vec<_> = args.iter().map(shape).collect();
            format!("({bracket} {} {})", shape(receiver), args.join(" "))
        }
        ExprKind::Unary { op, operand } => format!("({}. {})", op.text(), shape(operand)),
        ExprKind::Binary { op, left, right } => {
            format!("({} {} {})", op.text(), shape(left), shape(right))
        }
        ExprKind::Conditional { condition, when_true, when_false } => {
            format!("(?: {} {} {})", shape(condition), shape(when_true), shape(when_false))
        }
        ExprKind::Coalesce { left, right } => format!("(?? {} {})", shape(left), shape(right)),
        ExprKind::Cast { ty, operand } => format!("(cast {} {})", type_shape(ty), shape(operand)),
        ExprKind::As { operand, ty } => format!("(as {} {})", shape(operand), type_shape(ty)),
        ExprKind::Is { operand, ty } => format!("(is {} {})", shape(operand), type_shape(ty)),
        ExprKind::New { ty, args, .. } => format!(
            "(new {}{})",
            ty.as_ref().map(type_shape).unwrap_or_default(),
            args.iter().map(|a| format!(" {}", shape(&a.value))).collect::<String>()
        ),
        ExprKind::TypeOf(ty) => format!("(typeof {})", type_shape(ty)),
        ExprKind::SizeOf(ty) => format!("(sizeof {})", type_shape(ty)),
        ExprKind::NameOf(inner) => format!("(nameof {})", shape(inner)),
        ExprKind::Default(ty) => {
            format!("(default {})", ty.as_ref().map(type_shape).unwrap_or_default())
        }
        ExprKind::Checked(inner) => format!("(checked {})", shape(inner)),
        ExprKind::Unchecked(inner) => format!("(unchecked {})", shape(inner)),
        ExprKind::Lambda { parameters, body } => format!(
            "(lambda ({}) {})",
            parameters.iter().map(|p| p.name.clone()).collect::<Vec<_>>().join(" "),
            shape(body)
        ),
        ExprKind::Tuple(elements) => format!(
            "(tuple {})",
            elements.iter().map(|e| shape(&e.value)).collect::<Vec<_>>().join(" ")
        ),
        ExprKind::Interpolation(parts) => {
            let parts: Vec<_> = parts
                .iter()
                .map(|p| match p {
                    InterpolationPart::Text(t) => format!("{t:?}"),
                    InterpolationPart::Hole { expr, .. } => shape(expr),
                })
                .collect();
            format!("(interp {})", parts.join(" "))
        }
        ExprKind::Assign { target, op, value } => format!(
            "({}= {} {})",
            op.map(|o| o.text()).unwrap_or(""),
            shape(target),
            shape(value)
        ),
        ExprKind::Paren(inner) => format!("(paren {})", shape(inner)),
        ExprKind::IsPattern { operand, pattern } => format!("(is {} {})", shape(operand), pattern_shape(pattern)),
        ExprKind::Switch { governing, arms } => format!(
            "(switch {}{})",
            shape(governing),
            arms.iter()
                .map(|a| match &a.guard {
                    Some(g) => format!(" ({} when {} => {})", pattern_shape(&a.pattern), shape(g), shape(&a.value)),
                    None => format!(" ({} => {})", pattern_shape(&a.pattern), shape(&a.value)),
                })
                .collect::<String>()
        ),
    }
}

fn designation_shape(d: &Designation) -> String {
    match d {
        Designation::Single { name, .. } => name.clone(),
        Designation::Discard(_) => "_".into(),
        Designation::Parenthesized(parts) => format!("({})", parts.iter().map(designation_shape).collect::<Vec<_>>().join(" ")),
    }
}

fn pattern_shape(p: &Pattern) -> String {
    match &p.kind {
        PatternKind::Constant(e) => shape(e),
        PatternKind::Type(t) => format!("type:{}", type_shape(t)),
        PatternKind::Declaration { ty, designation } => format!("(decl {} {})", type_shape(ty), designation_shape(designation)),
        PatternKind::Var(d) => format!("(var {})", designation_shape(d)),
        PatternKind::Discard => "_".into(),
        PatternKind::Not(i) => format!("(not {})", pattern_shape(i)),
        PatternKind::And(a, b) => format!("(and {} {})", pattern_shape(a), pattern_shape(b)),
        PatternKind::Or(a, b) => format!("(or {} {})", pattern_shape(a), pattern_shape(b)),
        PatternKind::Paren(i) => format!("(ppat {})", pattern_shape(i)),
        PatternKind::Relational { op, value } => format!("({} {})", op.text(), shape(value)),
        PatternKind::Recursive { ty, positional, properties, designation } => {
            let subs = |s: &Vec<Subpattern>| {
                s.iter()
                    .map(|s| match &s.name {
                        Some(n) => format!(" {}:{}", shape(n), pattern_shape(&s.pattern)),
                        None => format!(" {}", pattern_shape(&s.pattern)),
                    })
                    .collect::<String>()
            };
            format!(
                "(rec{}{}{}{})",
                ty.as_ref().map(|t| format!(" {}", type_shape(t))).unwrap_or_default(),
                positional.as_ref().map(|s| format!(" (pos{})", subs(s))).unwrap_or_default(),
                properties.as_ref().map(|s| format!(" (props{})", subs(s))).unwrap_or_default(),
                designation.as_ref().map(|d| format!(" {}", designation_shape(d))).unwrap_or_default(),
            )
        }
        PatternKind::List { patterns, .. } => format!("(list {})", patterns.iter().map(pattern_shape).collect::<Vec<_>>().join(" ")),
        PatternKind::Slice(i) => format!("(slice{})", i.as_ref().map(|i| format!(" {}", pattern_shape(i))).unwrap_or_default()),
    }
}

fn type_shape(ty: &TypeRef) -> String {
    let mut out = match &ty.kind {
        TypeRefKind::Predefined(kw) => kw.text().to_string(),
        TypeRefKind::Inferred => "var".to_string(),
        TypeRefKind::Named(parts) => parts
            .iter()
            .map(|p| {
                if p.type_args.is_empty() {
                    p.name.clone()
                } else {
                    format!(
                        "{}<{}>",
                        p.name,
                        p.type_args.iter().map(type_shape).collect::<Vec<_>>().join(",")
                    )
                }
            })
            .collect::<Vec<_>>()
            .join("."),
        TypeRefKind::Tuple(elements) => format!(
            "({})",
            elements.iter().map(|e| type_shape(&e.ty)).collect::<Vec<_>>().join(",")
        ),
    };
    if ty.nullable {
        out.push('?');
    }
    for rank in &ty.array_ranks {
        out.push('[');
        for _ in 1..*rank {
            out.push(',');
        }
        out.push(']');
    }
    out
}

#[test]
fn precedence_follows_c_sharp_rather_than_convenience() {
    assert_eq!(shape(&ok("1 + 2 * 3")), "(+ 1 (* 2 3))");
    assert_eq!(shape(&ok("1 * 2 + 3")), "(+ (* 1 2) 3)");
    assert_eq!(shape(&ok("1 - 2 - 3")), "(- (- 1 2) 3)", "subtraction is left-associative");
    assert_eq!(shape(&ok("1 << 2 + 3")), "(<< 1 (+ 2 3))", "shift binds looser than addition");
    // the three bitwise levels: easy to collapse into one, and wrong
    assert_eq!(shape(&ok("a | b ^ c & d")), "(| a (^ b (& c d)))");
    assert_eq!(shape(&ok("a || b && c")), "(|| a (&& b c))");
    assert_eq!(shape(&ok("a == b && c != d")), "(&& (== a b) (!= c d))");
}

#[test]
fn coalesce_and_conditional_lean_right() {
    assert_eq!(shape(&ok("a ?? b ?? c")), "(?? a (?? b c))");
    assert_eq!(shape(&ok("a ? b : c ? d : e")), "(?: a b (?: c d e))");
    assert_eq!(shape(&ok("a ?? b ? c : d")), "(?: (?? a b) c d)", "?? binds tighter than ?:");
}

#[test]
fn member_access_and_calls_chain_to_the_left() {
    assert_eq!(shape(&ok("a.b.c")), "(. (. a b) c)");
    assert_eq!(shape(&ok("a.b(c).d")), "(. (call (. a b) c) d)");
    assert_eq!(shape(&ok("a[1][2]")), "([] ([] a 1) 2)");
    assert_eq!(shape(&ok("grid[1, 2]")), "([] grid 1 2)");
}

#[test]
fn null_conditional_access_is_recorded_on_the_access_itself() {
    assert_eq!(shape(&ok("a?.b")), "(?. a b)");
    assert_eq!(shape(&ok("a?.b.c")), "(. (?. a b) c)");
    assert_eq!(shape(&ok("a?[0]")), "(?[] a 0)");
}

#[test]
fn a_less_than_is_a_type_argument_list_only_when_what_follows_says_so() {
    // the whole reason the parser speculates
    assert_eq!(shape(&ok("a < b")), "(< a b)");
    assert_eq!(shape(&ok("a < b > c")), "(> (< a b) c)", "arithmetic, not a generic name");
    assert_eq!(shape(&ok("f<int>(x)")), "(call f<int> x)");
    assert_eq!(shape(&ok("a.f<int>(x)")), "(call (. a f<int>) x)");
    assert_eq!(shape(&ok("f<int, string>(x)")), "(call f<int,string> x)");
    assert_eq!(shape(&ok("a.b<C.D>(x)")), "(call (. a b<C.D>) x)");
}

/// `>>` is not a token, so that `List<List<int>>` can close; the parser rejoins two
/// adjacent `>` into a shift. The grammar corpus found this: `f<List<int>>(x)` parsed as
/// arithmetic until the lexer stopped producing `>>`.
#[test]
fn two_closing_angle_brackets_are_a_shift_or_a_nested_generic_by_context() {
    assert_eq!(shape(&ok("a >> b")), "(>> a b)");
    assert_eq!(shape(&ok("a >> b >> c")), "(>> (>> a b) c)");
    assert_eq!(shape(&ok("a >> 2 + 1")), "(>> a (+ 2 1))", "shift binds looser than addition");
    assert_eq!(shape(&ok("f<List<int>>(x)")), "(call f<List<int>> x)");
    assert_eq!(shape(&ok("typeof(Dictionary<string, List<int>>)")), "(typeof Dictionary<string,List<int>>)");
    assert_eq!(shape(&ok("x as List<int>[]")), "(as x List<int>[])");
}

#[test]
fn a_cast_is_told_from_a_parenthesised_expression_by_what_follows_it() {
    assert_eq!(shape(&ok("(int)x")), "(cast int x)");
    assert_eq!(shape(&ok("(int) - y")), "(cast int (-. y))", "a predefined type always casts");
    assert_eq!(shape(&ok("(x) - y")), "(- (paren x) y)", "a named type does not");
    assert_eq!(shape(&ok("(T)x")), "(cast T x)");
    assert_eq!(shape(&ok("(a.b)")), "(paren (. a b))");
    assert_eq!(shape(&ok("(List<int>)x")), "(cast List<int> x)");
}

#[test]
fn lambdas_parse_in_every_spelling() {
    assert_eq!(shape(&ok("x => x")), "(lambda (x) x)");
    assert_eq!(shape(&ok("(a, b) => a + b")), "(lambda (a b) (+ a b))");
    assert_eq!(shape(&ok("() => 1")), "(lambda () 1)");
    assert_eq!(shape(&ok("(int x) => x")), "(lambda (x) x)");
    // the Phase 3 gate, from EVALUATOR.md section 4
    assert_eq!(
        shape(&ok("list.Where(x => x.Id > 5).Select(x => x.Name).ToList()")),
        "(call (. (call (. (call (. list Where) (lambda (x) (> (. x Id) 5))) Select) \
         (lambda (x) (. x Name))) ToList))"
    );
}

#[test]
fn a_tuple_is_not_a_parenthesised_expression() {
    assert_eq!(shape(&ok("(a)")), "(paren a)");
    assert_eq!(shape(&ok("(a, b)")), "(tuple a b)");
    assert_eq!(shape(&ok("(a, b, c)")), "(tuple a b c)");
}

#[test]
fn the_operators_that_take_types_take_types() {
    assert_eq!(shape(&ok("x is string")), "(is x string)");
    assert_eq!(shape(&ok("x as MyType")), "(as x MyType)");
    assert_eq!(shape(&ok("sizeof(int)")), "(sizeof int)");
    assert_eq!(shape(&ok("typeof(List<int>)")), "(typeof List<int>)");
    assert_eq!(shape(&ok("default(int?)")), "(default int?)");
    assert_eq!(shape(&ok("x is int[]")), "(is x int[])");
}

#[test]
fn assignment_leans_right_and_keeps_its_operator() {
    assert_eq!(shape(&ok("a = b = c")), "(= a (= b c))");
    assert_eq!(shape(&ok("a += 1")), "(+= a 1)");
    assert_eq!(shape(&ok("a.b[0] = 1")), "(= ([] (. a b) 0) 1)");
}

#[test]
fn interpolation_parses_its_holes_and_keeps_their_spans() {
    let text = "$\"a{b + c}d\"";
    let expr = ok(text);
    assert_eq!(shape(&expr), "(interp \"a\" (+ b c) \"d\")");

    // a hole's span must point into the original text, not into the hole's own slice
    let ExprKind::Interpolation(parts) = &expr.kind else { panic!("not an interpolation") };
    let InterpolationPart::Hole { expr: hole, .. } = &parts[1] else { panic!("no hole") };
    assert_eq!(hole.span.slice(text), Some("b + c"));
}

#[test]
fn spans_cover_what_was_written() {
    let text = "outer.inner[2]";
    let expr = ok(text);
    assert_eq!(expr.span.slice(text), Some("outer.inner[2]"));
    let ExprKind::Index { receiver, .. } = &expr.kind else { panic!("not an index") };
    assert_eq!(receiver.span.slice(text), Some("outer.inner"));
}

#[test]
fn the_pseudo_variables_reach_the_ast() {
    assert_eq!(shape(&ok("$exception")), "$exception");
    assert_eq!(shape(&ok("$exception.Message")), "(. $exception Message)");
}

#[test]
fn a_failure_says_what_was_wrong_and_where() {
    let parsed = parse("a +");
    assert_eq!(parsed.diagnostics.len(), 1);
    assert!(parsed.diagnostics[0].message.contains("expected an expression"));

    let parsed = parse("a b");
    assert!(parsed.diagnostics[0].message.contains("after the end of the expression"));
    assert!(parsed.expr.is_some(), "the part that did parse is still returned");
}

#[test]
fn a_query_expression_is_refused_by_name_rather_than_by_accident() {
    let parsed = parse("from x in xs select x");
    let first = &parsed.diagnostics[0];
    assert_eq!(first.kind, DiagnosticKind::Unsupported);
    assert!(first.message.contains("method-chain"), "{}", first.message);
}

/// The pattern grammar's decisions (2026-10-25), each one Roslyn's reading in the oracle
/// corpus: a bare type or name after `is` stays a type test, a dotted name inside a
/// combinator is a constant, and the combinators group `or` over `and` over `not`.
#[test]
fn a_pattern_after_is_reads_as_roslyn_reads_it() {
    assert_eq!(shape(&ok("x is Color.Red")), "(is x Color.Red)", "a name alone is a type test");
    assert_eq!(shape(&ok("x is _")), "(is x _)");
    assert_eq!(shape(&ok("x is null")), "(is x null)");
    assert_eq!(shape(&ok("x is not Color.Red")), "(is x (not (. Color Red)))");
    assert_eq!(shape(&ok("x is not int?")), "(is x (not type:int?))");
    assert_eq!(shape(&ok("x is > 0 and < 10 or 100")), "(is x (or (and (> 0) (< 10)) 100))");
    assert_eq!(shape(&ok("x is not not null")), "(is x (not (not null)))");
    assert_eq!(shape(&ok("x is > 1 + 2")), "(is x (> (+ 1 2)))", "a relational operand is a shift expression");
    assert_eq!(shape(&ok("x is 1 == y")), "(== (is x 1) y)");
    assert_eq!(shape(&ok("x is (1)")), "(is x (paren 1))", "a parenthesised constant is an expression");
    assert_eq!(shape(&ok("x is (> 1)")), "(is x (ppat (> 1)))");
    assert_eq!(shape(&ok("x is (1, 2)")), "(is x (rec (pos 1 2)))");
    assert_eq!(shape(&ok("x is string { Length: > 2 } s")), "(is x (rec string (props Length:(> 2)) s))");
    assert_eq!(shape(&ok("x is { A.B: 1 }")), "(is x (rec (props (. A B):1)))");
    assert_eq!(shape(&ok("x is var (a, b)")), "(is x (var (a b)))");
    assert_eq!(shape(&ok("x is [1, .., var r]")), "(is x (list 1 (slice) (var r)))");
}

/// A `?` after a type in a pattern is `Nullable` or a conditional's, and only the tokens
/// after it decide (Roslyn's readings, probed 2026-10-25).
#[test]
fn a_question_mark_after_a_pattern_s_type_is_decided_by_what_follows() {
    assert_eq!(shape(&ok("x is int? n")), "(is x (decl int? n))");
    assert_eq!(shape(&ok("x is int ? a : b")), "(?: (is x int) a b)");
    assert_eq!(shape(&ok("x is A? ? b : c")), "(?: (is x A?) b c)");
    assert_eq!(shape(&ok("x is int ? a.b : c")), "(?: (is x int) (. a b) c)");
    assert_eq!(shape(&ok("x is A? b or null")), "(is x (or (decl A? b) null))");
    assert_eq!(shape(&ok("x as int ? a : b")), "(?: (as x int) a b)");
    assert_eq!(shape(&ok("x as int? ?? 0")), "(?? (as x int?) 0)");
    assert!(!parse("x is A? b && c").diagnostics.is_empty(), "Roslyn reads this `?` as a conditional's");
}

#[test]
fn a_declaration_pattern_scopes_to_the_rest_of_the_expression() {
    assert_eq!(shape(&ok("o is string s && s.Length > 2")), "(&& (is o (decl string s)) (> (. s Length) 2))");
    assert_eq!(shape(&ok("o is int i ? i : 0")), "(?: (is o (decl int i)) i 0)");
    let text = "o is string s && s.Length > 2";
    let ExprKind::Binary { left, .. } = &ok(text).kind else { panic!("not &&") };
    let ExprKind::IsPattern { pattern, .. } = &left.kind else { panic!("not a pattern") };
    let PatternKind::Declaration { designation: Designation::Single { span, .. }, ty } = &pattern.kind else { panic!("not a declaration") };
    assert_eq!(span.slice(text), Some("s"));
    assert_eq!(ty.span.slice(text), Some("string"));
}

#[test]
fn a_switch_expression_binds_between_unary_and_multiplicative() {
    assert_eq!(shape(&ok("x switch { 1 => a, _ => b }")), "(switch x (1 => a) (_ => b))");
    assert_eq!(shape(&ok("-x switch { _ => 0 }")), "(switch (-. x) (_ => 0))");
    assert_eq!(shape(&ok("a * b switch { _ => 0 }")), "(* a (switch b (_ => 0)))");
    assert_eq!(shape(&ok("x switch { _ => 0 } + 1")), "(+ (switch x (_ => 0)) 1)");
    assert_eq!(shape(&ok("x switch { int i when i > 5 => i, _ => 0, }")), "(switch x ((decl int i) when (> i 5) => i) (_ => 0))");
    assert_eq!(shape(&ok("x switch { _ when y => 1 }")), "(switch x (_ when y => 1))", "a guard is not a lambda");
}

#[test]
fn a_pattern_in_an_interpolation_hole_keeps_its_spans() {
    let text = "$\"{o is string s}\"";
    let ExprKind::Interpolation(parts) = &ok(text).kind else { panic!("not an interpolation") };
    let InterpolationPart::Hole { expr, .. } = &parts[0] else { panic!("no hole") };
    let ExprKind::IsPattern { pattern, .. } = &expr.kind else { panic!("not a pattern") };
    assert_eq!(pattern.span.slice(text), Some("string s"));
}

#[test]
fn the_parser_terminates_on_anything() {
    for text in [
        "", "(", ")", "((((", "a.", "a[", "a(", "?", "??", "=>", "a =>", "<", "a<", "a<b", "$\"",
        "$\"{", "1 ? 2", "(int)", "new", "new[", "a ? b :", "...", "@", "'", "a ?? ", "()",
        "x is", "x is not", "x is (", "x is {", "x is [", "x is { A:", "x is var", "x is var (",
        "x is > ", "x is 1 and", "x is (1,", "x switch", "x switch {", "x switch { 1", "x switch { 1 =>",
        "x switch { _ when", "x is string { Length: > 2 } s and", "x is ..", "x is [..",
    ] {
        // the claim is only that it returns at all, with no panic and no hang
        let _ = parse(text);
    }
}
