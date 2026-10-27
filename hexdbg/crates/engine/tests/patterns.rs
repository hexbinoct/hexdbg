//! Patterns after `is` and `switch` expressions (`EVALUATOR.md` section 8, "Built 2026-10-25
//! ... patterns"). Every expected value, type and refusal is the .NET 10 compiler's: each
//! expression was compiled and run at the same stop on a copy of the corpus program
//! (2026-10-25), the refusals' sentences read off the build. A refusal of a shape that is not
//! built here (a list pattern, a positional one) is this evaluator's sentence and says so.
//! Nothing runs in the program for any row -- a property pattern's getter is interpreted --
//! so every `funcEval` mode answers alike.

mod common;

use std::sync::mpsc::Receiver;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use common::{built, marker_line, repo_root, wait_stopped};
use engine::{DebugEvent, Engine, Error, EvalContext, FuncEvalOverrides, LaunchConfig, LineBreakpoint, Reply, Request, Variable};

/// One debuggee at a time (`gates.rs`, 2026-09-25).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct Stop {
    engine: Engine,
    _events: Receiver<DebugEvent>,
    frame_id: u32,
    _one: MutexGuard<'static, ()>,
}

impl Stop {
    fn at(project: &str, marker: &str, mode: &str) -> Stop {
        let one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dll = built(project);
        let (engine, events) = Engine::start().expect("engine (needs dbgshim)");
        engine
            .request(Request::Launch(LaunchConfig {
                program: dll.clone(),
                args: vec![],
                cwd: Some(dll.parent().unwrap().to_path_buf()),
                env: vec![],
                stop_at_entry: false,
                just_my_code: true,
                step_filtering: true,
                func_eval: FuncEvalOverrides { mode: Some(mode.into()), timeout_ms: None },
            }))
            .expect("launch");
        let source = repo_root().join("difftest/corpus").join(project).join("Program.cs");
        let breakpoint = LineBreakpoint { line: marker_line(&source, marker), ..Default::default() };
        engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![breakpoint] }).unwrap();
        engine.request(Request::ConfigurationDone).unwrap();
        let (_, thread_id) = wait_stopped(&events, Duration::from_secs(60));
        let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
        Stop { engine, _events: events, frame_id: frames[0].id, _one: one }
    }

    fn eval(&self, expression: &str) -> Result<Variable, Error> {
        match self.engine.request(Request::Evaluate { expression: expression.into(), frame_id: Some(self.frame_id), context: EvalContext::Watch }) {
            Ok(Reply::Evaluate(v)) => Ok(v),
            Ok(other) => panic!("unexpected reply {other:?}"),
            Err(e) => Err(e),
        }
    }

    fn answer(&self, expression: &str) -> std::result::Result<(String, String), String> {
        match self.eval(expression) {
            Ok(v) if v.lazy => Err(format!("offered, not answered: {}", v.value)),
            Ok(v) => Ok((v.value, v.type_name)),
            Err(e) => Err(e.to_string()),
        }
    }
}

impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.engine.request(Request::Disconnect { terminate: true });
    }
}

type Answer = std::result::Result<(String, String), String>;
type Row = (&'static str, Answer);

fn yes() -> Answer {
    Ok(("true".into(), "bool".into()))
}
fn no() -> Answer {
    Ok(("false".into(), "bool".into()))
}
fn ok(value: &str, ty: &str) -> Answer {
    Ok((value.into(), ty.into()))
}
fn err(sentence: &str) -> Answer {
    Err(sentence.into())
}
/// A throw is an answer (`EVALUATOR.md` section 8 question 4): the expression and the
/// exception named, the exception's type as the type.
fn threw(expression: &str, exception: &str) -> Answer {
    Ok((format!("'{expression}' threw an exception of type '{exception}'"), exception.into()))
}
const SWITCH_EXCEPTION: &str = "System.Runtime.CompilerServices.SwitchExpressionException";

const CS0165_S: &str = "Use of unassigned local variable 's'";
const CS8510: &str = "The pattern is unreachable. It has already been handled by a previous arm of the switch expression or it is impossible to match.";
const CS8780: &str = "A variable may not be declared within a 'not' or 'or' pattern.";
const CS8506: &str = "No best type was found for the switch expression.";

/// `nc-evaluate`'s `BREAK14`, in `Main`: strings, a null class, a class declared at its base
/// and holding a subclass (`TestCallParentOverride`), every primitive, an enum.
fn evaluate_table() -> Vec<Row> {
    let never = |ty: &str| err(&format!("An expression of type '{ty}' can never match the provided pattern."));
    let cs8121 = |s: &str, t: &str| err(&format!("An expression of type '{s}' cannot be handled by a pattern of type '{t}'."));
    vec![
        // constant patterns, the constant converted to the input's type
        ("test_int is 1", yes()),
        ("test_int is 2", no()),
        ("test_int is 'a'", no()),
        ("test_int is 0x1", yes()),
        ("test_int is int.MaxValue", no()),
        ("test_int is 1 + 0", yes()),
        ("test_int is (1)", yes()),
        ("test_int is 1L", err("Cannot implicitly convert type 'long' to 'int'. An explicit conversion exists (are you missing a cast?)")),
        ("test_int is 1u", err("Cannot implicitly convert type 'uint' to 'int'. An explicit conversion exists (are you missing a cast?)")),
        ("test_int is null", err("Cannot convert null to 'int' because it is a non-nullable value type")),
        ("test_int is \"a\"", err("Cannot implicitly convert type 'string' to 'int'")),
        ("test_int is i1", err("A constant value of type 'int' is expected")),
        ("test_decimal is 1", yes()),
        ("test_decimal is 1.0m", yes()),
        ("test_decimal is 1.5", err("Literal of type double cannot be implicitly converted to type 'decimal'; use an 'M' suffix to create a literal of this type")),
        ("A_string is \"A\"", yes()),
        ("A_string is \"a\"", no()),
        ("A_string is null", no()),
        ("str_null is null", yes()),
        ("str_null is \"A\"", no()),
        ("A_string is 1", err("Cannot implicitly convert type 'int' to 'string'")),
        ("test_null is null", yes()),
        ("A_class is null", no()),
        ("A_class is not null", yes()),
        ("test_null is not null", no()),
        ("test_struct is null", err("Cannot convert null to 'test_struct1_t' because it is a non-nullable value type")),
        ("test_struct is (1)", err("Cannot implicitly convert type 'int' to 'VSCodeTestEvaluate.test_struct1_t'")),
        ("enumUnary is enumUnary_t.TWO", yes()),
        ("enumUnary is enumUnary_t.ONE", no()),
        ("enumUnary is 0", no()),
        ("enumUnary is not enumUnary_t.ONE", yes()),
        ("enumUnary is 1", err("Cannot implicitly convert type 'int' to 'VSCodeTestEvaluate.enumUnary_t'. An explicit conversion exists (are you missing a cast?)")),
        ("charUnary is '영'", yes()),
        ("charUnary is 50689", err("Cannot implicitly convert type 'int' to 'char'. An explicit conversion exists (are you missing a cast?)")),
        ("longUnary is -8", yes()),
        ("ulongUnary is 8", yes()),
        ("uintUnary is 7", yes()),
        ("uintUnary is -7", err("Constant value '-7' cannot be converted to a 'uint'")),
        ("byteUnary is 300", err("Constant value '300' cannot be converted to a 'byte'")),
        ("byteUnary is 5", yes()),
        ("sbyteUnary is -5", yes()),
        ("doubleUnary is 2.02", yes()),
        ("floatUnary is 3.03f", yes()),
        ("floatUnary is 3.03", err("Literal of type double cannot be implicitly converted to type 'float'; use an 'F' suffix to create a literal of this type")),
        ("doubleUnary is double.NaN", no()),
        ("doubleUnary is not double.NaN", yes()),
        ("boolToString is true", yes()),
        ("testString2 is \"test\"", yes()),
        ("null is null", err("Invalid operand for pattern match; value required, but found '<null>'.")),
        ("test_int is default", err("A default literal 'default' is not valid as a pattern. Use another literal (e.g. '0' or 'null') as appropriate. To match everything, use a discard pattern '_'.")),
        // type and declaration patterns, checked against the declared type
        ("A_string is string s", yes()),
        ("A_string is not int", cs8121("string", "int")),
        ("A_string is int i", cs8121("string", "int")),
        ("A_class is coalesce_test_B b", cs8121("coalesce_test_A", "coalesce_test_B")),
        ("TestCallParentOverride is test_child c && c.i_child == 402", yes()),
        ("TestCallParentOverride is int i", cs8121("test_parent", "int")),
        ("TestCallParentOverride is IDisposable d", no()),
        ("A_string is IDisposable d", cs8121("string", "IDisposable")),
        ("test_int is IComparable c", yes()),
        ("test_int is long l", cs8121("int", "long")),
        ("test_int is object o", yes()),
        ("1 is string s", cs8121("int", "string")),
        ("test_int is int? n", err("It is not legal to use nullable type 'int?' in a pattern; use the underlying type 'int' instead.")),
        ("test_int is not int?", err("It is not legal to use nullable type 'int?' in a pattern; use the underlying type 'int' instead.")),
        ("test_null is coalesce_test_A x", no()),
        ("A_class is coalesce_test_A x && x.A == \"A\"", yes()),
        ("enumUnary is enumUnary_t e", yes()),
        ("5 is int i && i == 5", yes()),
        ("test_int is int _", yes()),
        ("test_int is var _", yes()),
        ("test_int is var v && v == 1", yes()),
        ("A_string is var x && x == \"A\"", yes()),
        // combinators and relational patterns
        ("test_int is 1 or 2", yes()),
        ("test_int is not 1", no()),
        ("test_int is > 0 and < 5", yes()),
        ("test_int is < 0 or > 5", no()),
        ("test_int is not (1 or 2)", no()),
        ("test_int is 1 or 1", yes()),
        ("test_int is not 1 or not 2", yes()),
        ("test_int is int and > 0", yes()),
        ("test_int is (1 or 2) and not 2", yes()),
        ("test_int is -1 or 1", yes()),
        ("test_int is (> 0)", yes()),
        ("test_int is >= 1 and <= 1", yes()),
        ("test_decimal is > 0.5m", yes()),
        ("test_decimal is > 0", yes()),
        ("doubleUnary is > 2", yes()),
        ("doubleUnary is >= 2.02 and <= 2.02", yes()),
        ("doubleUnary is < 0 or >= 0", yes()),
        ("charUnary is >= 'a'", yes()),
        ("enumUnary is > enumUnary_t.ONE", yes()),
        ("longUnary is < 0", yes()),
        ("A_string.Length is > 0 and < 10", yes()),
        ("A_string is > 1", err("Cannot implicitly convert type 'int' to 'string'")),
        ("test_int is > 1.5", err("Cannot implicitly convert type 'double' to 'int'. An explicit conversion exists (are you missing a cast?)")),
        ("doubleUnary is < double.NaN", err("Relational patterns may not be used for a floating-point NaN.")),
        ("test_int is > null", err("Cannot convert null to 'int' because it is a non-nullable value type")),
        // what can never match (CS8518)
        ("test_int is 1 and 2", never("int")),
        ("test_int is > 5 and < 3", never("int")),
        ("test_int is > 1 and < 2", never("int")),
        ("test_int is not int", never("int")),
        ("test_int is < int.MinValue", never("int")),
        ("byteUnary is > 255", never("byte")),
        ("boolToString is true and false", never("bool")),
        ("A_string is null and not null", never("string")),
        ("A_string is \"a\" and \"b\"", never("string")),
        ("A_class is coalesce_test_A and null", never("coalesce_test_A")),
        ("TestCallParentOverride is test_child and null", never("test_parent")),
        ("doubleUnary is > 1 and < 1", never("double")),
        ("doubleUnary is > 2.02 and < 2.02", never("double")),
        ("charUnary is > 'z' and < 'a'", never("char")),
        ("test_decimal is > 1 and < 1", never("decimal")),
        ("A_string is not string", no()),
        ("boolToString is true or false", yes()),
        // property patterns
        ("A_string is { Length: 1 }", yes()),
        ("A_string is { Length: > 5 }", no()),
        ("str_null is { }", no()),
        ("A_string is { } s && s.Length == 1", yes()),
        ("A_class is { A: \"A\" }", yes()),
        ("A_class is { A: { Length: 1 } }", yes()),
        ("A_class is { A.Length: 1 }", yes()),
        ("test_struct is { field_i1: 0 }", yes()),
        ("test_null is { A: \"A\" }", no()),
        ("TestCallParentOverride is test_child { i_child: 402 }", yes()),
        ("TestCallParentOverride is test_parent { i_parent: 302 }", yes()),
        ("testClass is { data: 12 }", yes()),
        ("array1 is { Length: 5 }", yes()),
        ("A_string is { Nope: 1 }", err("'string' does not contain a definition for 'Nope'")),
        ("TestCallParentOverride is { i_child: 402 }", err("'test_parent' does not contain a definition for 'i_child'")),
        // a declared variable's scope and definite assignment
        ("(test_int is int i) && i == 1", yes()),
        ("test_int is int i || i == 1", yes()),
        ("A_string is string s || s.Length == 1", err(CS0165_S)),
        ("A_class is coalesce_test_A a || a.A == \"A\"", err("Use of unassigned local variable 'a'")),
        ("s.Length > 0 && A_string is string s", err("Cannot use local variable 's' before it is declared")),
        ("A_string is string s && s.Length == 1 || s.Length == 2", err(CS0165_S)),
        ("A_string is not string s || s.Length == 1", yes()),
        ("A_string is not string s && s.Length == 1", err(CS0165_S)),
        ("A_string is not string s ? s.Length : 0", err(CS0165_S)),
        ("A_string is not string s ? 0 : s.Length", ok("1", "int")),
        ("!(A_string is string s) ? 0 : s.Length", ok("1", "int")),
        ("!(A_string is string s) || s.Length == 1", yes()),
        ("A_string is string s == true && s.Length == 1", yes()),
        ("(A_string is string s) & s.Length == 1", err(CS0165_S)),
        ("A_string is string s && (s.Length == 1 || s == \"A\")", yes()),
        ("A_string is string s ? s : s", err(CS0165_S)),
        ("A_string is string s ? s.Length : -1", ok("1", "int")),
        ("A_string is string s && s.Length > 0 ? s : \"none\"", ok("\"A\"", "string")),
        ("A_string is { Length: var n } && n == 1", yes()),
        ("A_string is string s and { Length: 1 }", yes()),
        ("A_string is not (string s)", no()),
        ("A_string is not null and string s", yes()),
        ("A_string is not not string s", yes()),
        ("A_string is not string s", no()),
        ("A_string is string s or null", err(CS8780)),
        ("A_string is (string s) or null", err(CS8780)),
        ("A_string is null or not string s", err(CS8780)),
        ("A_string is not string s and not null", err(CS8780)),
        ("A_string is string _ or null", yes()),
        ("A_string is string s && str_null is string s", err("A local variable or function named 's' is already defined in this scope")),
        ("A_string is string test_int", err("A local or parameter named 'test_int' cannot be declared in this scope because that name is used in an enclosing local scope to define a local or parameter")),
        ("TestCallParentOverride is not test_child c ? 0 : c.i_child", ok("402", "int")),
        ("(test_int is var q) && q > 0 && (test_int is var r) && r == q", yes()),
        ("test_int is not int i ? 0 : i", never("int")),
        // switch expressions
        ("test_int switch { 1 => \"one\", _ => \"other\" }", ok("\"one\"", "string")),
        ("test_int switch { 1 => 1, _ => 2.5 }", ok("1", "double")),
        ("test_int switch { 1 => 1, _ => 2L }", ok("1", "long")),
        ("test_int switch { 1 => 'a', _ => 1 }", ok("97", "int")),
        ("test_int switch { > 0 => \"pos\", < 0 => \"neg\", _ => \"zero\" }", ok("\"pos\"", "string")),
        ("test_int switch { int i when i > 0 => i * 10, _ => 0 }", ok("10", "int")),
        ("test_int switch { int i when i > 5 => i, int i => -i }", ok("-1", "int")),
        ("test_int switch { var x => x + 1 }", ok("2", "int")),
        ("test_int switch { 1 when false => 1, 1 => 2, _ => 3 }", ok("2", "int")),
        ("test_int switch { 1 => 1, var x when x > 0 => x, _ => 0 }", ok("1", "int")),
        ("test_int switch { int x => x } + 1", ok("2", "int")),
        ("A_string switch { \"A\" => 1, null => 0, _ => 2 }", ok("1", "int")),
        ("A_string switch { { Length: 1 } => \"one\", _ => \"many\" }", ok("\"one\"", "string")),
        ("test_int switch { 1 => null, _ => \"x\" }", ok("null", "string")),
        ("test_int switch { 1 => A_string, _ => str_null }", ok("\"A\"", "string")),
        ("enumUnary switch { enumUnary_t.ONE => 1, enumUnary_t.TWO => 2, _ => 0 }", ok("2", "int")),
        ("1 switch { 1 => 2, _ => 3 }", ok("2", "int")),
        ("test_int switch { _ when A_string is string s => s.Length, _ => 0 }", ok("1", "int")),
        ("A_string is string s && test_int switch { 1 => s.Length, _ => 0 } == 1", yes()),
        // No arm matches: the program's SwitchExpressionException, answered as a throw -- the
        // whole expression's, and an operand's, which the fold carries out as the same throw.
        ("test_int switch { 2 => \"two\" }", threw("test_int switch { 2 => \"two\" }", SWITCH_EXCEPTION)),
        ("(test_int switch { 2 => 2 }) + 1", threw("(test_int switch { 2 => 2 }) + 1", SWITCH_EXCEPTION)),
        ("test_int switch { _ => 1, 1 => 2 }", err(CS8510)),
        ("test_int switch { > 0 => 1, 1 => 2, _ => 3 }", err(CS8510)),
        ("test_int switch { 1 or 2 => 1, 2 => 2, _ => 0 }", err(CS8510)),
        ("test_int switch { _ => 1, _ => 2 }", err(CS8510)),
        ("test_int switch { int i => 1, _ => 2 }", err(CS8510)),
        ("test_int switch { < 0 => 1, >= 0 => 2, _ => 3 }", err(CS8510)),
        ("A_string switch { string s => 1, null => 2, _ => 3 }", err(CS8510)),
        ("boolToString switch { true => 1, false => 2, _ => 3 }", err(CS8510)),
        ("test_int switch { 1 => \"a\", 2 => 3 }", err(CS8506)),
        ("test_int switch { 1 => null, _ => null }", err(CS8506)),
        ("(test_int switch { int i => i }) + i", err("The name 'i' does not exist in the current context")),
        // not built here, refused by name
        ("A_string is [..]", err("'[..]' is not evaluated: a list pattern reads its input through Length or Count and an indexer, and that is not built here")),
    ]
}

/// `memory`'s `look`: an `object` holding a boxed 42, a `short`-backed enum, a null `string?`,
/// a sealed class, a struct, arrays.
fn memory_table() -> Vec<Row> {
    vec![
        ("boxed is int", yes()),
        ("boxed is int i && i == 42", yes()),
        ("boxed is 42", yes()),
        ("boxed is 42L", no()),
        ("boxed is long", no()),
        ("boxed is > 40", yes()),
        ("boxed is > 40L", no()),
        ("boxed is string s", no()),
        ("boxed is null", no()),
        ("boxed is not null", yes()),
        ("boxed is IComparable", yes()),
        ("boxed is { }", yes()),
        ("boxed is int and > 40", yes()),
        ("boxed is (int or long)", yes()),
        ("boxed is \"42\"", no()),
        ("boxed is 42.0", no()),
        ("boxed is Point p", no()),
        ("boxed is var o", yes()),
        ("boxed is > \"a\"", err("Relational patterns may not be used for a value of type 'string'.")),
        ("boxed switch { int i => i + 1, _ => 0 }", ok("43", "int")),
        ("boxed switch { string s => s.Length, int i when i > 100 => 1, int i => i, _ => -1 }", ok("42", "int")),
        ("shade is Shade.Dark", yes()),
        ("shade is Shade.Light", no()),
        ("shade is 0", no()),
        ("shade is (Shade)1", no()),
        ("shade is > Shade.Light", yes()),
        ("shade is < Shade.Light", no()),
        ("shade is Shade.Dark or Shade.Light", yes()),
        ("shade is not Shade.Dark", no()),
        ("shade is Shade s", yes()),
        ("shade switch { Shade.Light => \"l\", Shade.Dark => \"d\", _ => \"?\" }", ok("\"d\"", "string")),
        ("text is \"hi\"", yes()),
        ("text is { Length: 2 }", yes()),
        ("text is string { Length: > 1 } t && t == \"hi\"", yes()),
        ("text switch { \"hi\" => 1, \"ho\" => 2, _ => 0 }", ok("1", "int")),
        ("text switch { { Length: 2 } s => s, _ => \"\" }", ok("\"hi\"", "string")),
        ("nothing is null", yes()),
        ("nothing is { }", no()),
        ("nothing is not null", no()),
        ("nothing is \"x\"", no()),
        ("count is 0x01020304", yes()),
        ("count is int c && c > 0", yes()),
        ("holder is { Count: 7, Label: \"holder\" }", yes()),
        ("holder is Holder { Wide: > 0 }", yes()),
        ("holder is { Label.Length: 6 }", yes()),
        ("holder is { Count: > 7 }", no()),
        ("holder is null", no()),
        ("holder.Count switch { 7 => \"seven\", _ => \"other\" }", ok("\"seven\"", "string")),
        ("point is { X: 1, Y: 2 }", yes()),
        ("point is Point { X: > 0 } p && p.Y == 2", yes()),
        ("point is { X: 2 }", no()),
        ("point.X is 1 or 2", yes()),
        ("numbers is { Length: 3 }", yes()),
        ("numbers is int[] a && a.Length == 3", yes()),
        ("words is string[] { Length: 2 }", yes()),
        ("numbers[0] is 1", yes()),
        ("words[1] is \"b\"", yes()),
    ]
}

/// `generics`' stop: `int?` with and without a value, a null `string?`, generic boxes.
fn generics_table() -> Vec<Row> {
    vec![
        ("someInt is 7", yes()),
        ("someInt is int i && i == 7", yes()),
        ("someInt is null", no()),
        ("noneInt is null", yes()),
        ("someInt is > 5", yes()),
        ("noneInt is > 5", no()),
        ("someInt is not null", yes()),
        ("noneInt is not null", no()),
        ("someInt is { }", yes()),
        ("noneInt is { }", no()),
        ("someInt is >= 0 and <= 10", yes()),
        ("noneInt is null or 0", yes()),
        ("someInt is (> 5 and < 10) or 100", yes()),
        ("someInt switch { null => -1, int v => v * 2 }", ok("14", "int")),
        ("noneInt switch { null => -1, int v => v * 2 }", ok("-1", "int")),
        ("someInt is long l", err("An expression of type 'int?' cannot be handled by a pattern of type 'long'.")),
        ("someInt is 7L", err("Cannot implicitly convert type 'long' to 'int?'. An explicit conversion exists (are you missing a cast?)")),
        ("someInt is \"7\"", err("Cannot implicitly convert type 'string' to 'int?'")),
        ("noneText is null", yes()),
        ("boxInt is { Value: 42 }", yes()),
        ("boxInt is Box<int> { Value: > 40 }", yes()),
        ("boxInt is { Label: \"int\" } b && b.Value == 42", yes()),
        ("nested is { Value: { Value: 42 } }", yes()),
        ("nested is { Value.Value: 42 }", yes()),
        ("boxText is { Value: \"hi\" }", yes()),
        ("boxText is { Value.Length: 2 }", yes()),
        ("deep is { Value.Key: \"k\" }", yes()),
        ("point is { X: 2 }", yes()),
    ]
}

fn check(project: &str, marker: &str, table: fn() -> Vec<Row>) {
    let mut wrong = Vec::new();
    for mode in ["never", "onRequest", "always"] {
        let stop = Stop::at(project, marker, mode);
        for (expression, expected) in table() {
            let got = stop.answer(expression);
            if got != expected {
                wrong.push(format!("{expression} under {mode}\n    expected {expected:?}\n    got      {got:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{} rows differ from the compiler:\n{}", wrong.len(), wrong.join("\n"));
}

#[test]
fn patterns_answer_as_the_compiler_does_at_nc_evaluate() {
    check("ported/VSCodeTestEvaluate", "BREAK14", evaluate_table);
}

#[test]
fn patterns_over_boxes_enums_and_members_answer_as_the_compiler_does() {
    check("Memory", "look", memory_table);
}

#[test]
fn patterns_over_nullable_values_answer_as_the_compiler_does() {
    check("Generics", "generics", generics_table);
}
