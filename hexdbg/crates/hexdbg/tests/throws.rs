//! An expression that throws, read off the DAP wire (`EVALUATOR.md` section 8 question 4,
//! built 2026-10-25). A *refusal* -- the evaluator will not or cannot answer -- is
//! `success: false` with a reason. A *throw* -- the expression ran, by interpretation or by a
//! call made in the program, and the program's semantics raised -- follows vsdbg's answer as
//! measured for netcoredbg#239: `success: true`, the result naming the expression and the
//! exception's type, and `presentationHint.attributes: ["failedEvaluation"]`; the exception
//! object behind a `variablesReference` where the program holds one.
//!
//! These drive the real binary over stdio, because the shape is the protocol layer's: the
//! engine says *that* an evaluation threw, and only the wire says how. `HEXDBG_BIN` points
//! them at another build (an older one, to see them fail).
//!
//! Needs `dotnet` and dbgshim, as the engine's live tests do; fails rather than skips.

mod support;

use serde_json::{json, Value};
use support::{line_containing, marker_line, named, repo_root, rows_of, Dap};

/// What a throw looks like: answered, naming the expression and the type, marked failed.
/// `declared` is the expression's static type: the `type` reads as Visual Studio's,
/// `declared {exception}` (the user's decision of 2026-10-31; vsdbg's `int {System.Exception}`
/// for `Bcd(5,6)`, netcoredbg#239), and the exception's alone where it is `None`.
#[track_caller]
fn assert_throw(response: &Value, expression: &str, exception: &str, declared: Option<&str>) {
    assert_eq!(response["success"], true, "a throw is an answer, not a refusal: {response}");
    let body = &response["body"];
    assert_eq!(body["result"], format!("'{expression}' threw an exception of type '{exception}'"), "{response}");
    let ty = match declared {
        Some(declared) => format!("{declared} {{{exception}}}"),
        None => exception.to_string(),
    };
    assert_eq!(body["type"], ty, "{response}");
    assert_eq!(body["presentationHint"]["attributes"], json!(["failedEvaluation"]), "{response}");
    assert!(body["presentationHint"].get("lazy").is_none(), "a throw is not an offer: {response}");
}

#[track_caller]
fn assert_refusal(response: &Value, contains: &str) {
    assert_eq!(response["success"], false, "a refusal stays a refusal: {response}");
    assert!(response["message"].as_str().unwrap_or("").contains(contains), "{response}");
}

/// The interpreter's throws (item 8a: an inexact unbox, a null dereference, a division by
/// zero) and the engine's own (a member of a null, an element past the end, an integer
/// division by a zero local), under the default `onRequest`; none needs a call, so each is
/// answered at once and is not an offer. A refusal next to them keeps its shape. A
/// breakpoint condition that throws stops, and the breakpoint says the condition failed to
/// execute with the throw as its error (vsdbg's answer, the user's decision of 2026-10-26),
/// and a logpoint hole that throws renders the watch window's result in braces.
#[test]
fn an_expression_that_throws_is_answered_as_a_throw_and_a_refusal_as_a_refusal() {
    let source = repo_root().join("difftest/corpus/Basics/Program.cs");
    let call = line_containing(&source, "Probe(numbers, names, lookup, chain, text, flag, ratio, missing);");
    let probe = marker_line(&source, "probe");
    let breakpoints = vec![
        json!({ "line": call, "condition": "Raises.Quotient == 1" }),
        json!({ "line": probe }),
        json!({ "line": probe + 1, "logMessage": "q={Raises.Quotient} n={numbers.Length}" }),
    ];
    let (mut dap, _) = Dap::launch("Basics", "onRequest", breakpoints);

    // The condition threw: the stop is taken, and the breakpoint says what the condition
    // returned -- the behaviour recorded for a condition that cannot be evaluated, kept.
    let (said, message) = loop {
        let said = dap.event("breakpoint");
        let message = said["body"]["breakpoint"]["message"].as_str().unwrap_or("").to_string();
        if message.contains("condition") {
            break (said, message);
        }
    };
    // vsdbg's answer for a condition that throws (the user's decision, 2026-10-26): the
    // condition and the error, the error being the throw in Visual Studio's words for one --
    // the operand that threw and the exception's type -- not a refusal's "is not evaluated".
    assert_eq!(
        message,
        "The condition for a breakpoint failed to execute. The condition was 'Raises.Quotient == 1'. \
         The error returned was ''Raises.Quotient' threw an exception of type 'System.DivideByZeroException''.",
        "{said}"
    );
    assert_eq!(dap.request("continue", json!({ "threadId": 0 }))["success"], true);
    let frame = dap.stopped();

    // Interpreted: a getter's body raised.
    let r = dap.evaluate(frame, "Probes.FiveAsLong", "watch");
    assert_throw(&r, "Probes.FiveAsLong", "System.InvalidCastException", Some("long"));
    // Raised by the interpreter itself, so the program holds no exception object.
    assert_eq!(r["body"]["variablesReference"], 0, "{r}");
    assert_throw(&dap.evaluate(frame, "Raises.NullLength", "hover"), "Raises.NullLength", "System.NullReferenceException", Some("int"));
    assert_throw(&dap.evaluate(frame, "Raises.Quotient", "repl"), "Raises.Quotient", "System.DivideByZeroException", Some("int"));
    // The engine's own reads: what the program's `ldfld`, `ldelem` and `div` would raise.
    assert_throw(&dap.evaluate(frame, "chain.Next.Next.Name", "watch"), "chain.Next.Next.Name", "System.NullReferenceException", Some("string"));
    assert_throw(&dap.evaluate(frame, "numbers[9]", "watch"), "numbers[9]", "System.IndexOutOfRangeException", Some("int"));
    assert_throw(&dap.evaluate(frame, "names[9]", "watch"), "names[9]", "System.ArgumentOutOfRangeException", Some("string"));
    assert_throw(&dap.evaluate(frame, "numbers[0] / total", "watch"), "numbers[0] / total", "System.DivideByZeroException", Some("int"));

    // Refusals: a name the frame does not have, a compile error.
    assert_refusal(&dap.evaluate(frame, "nope", "watch"), "does not exist");
    assert_refusal(&dap.evaluate(frame, "lookup[0]", "watch"), "cannot convert from 'int' to 'string'");

    // The logpoint on the next line: the throwing hole in braces as the watch window shows
    // it, the other hole as its value.
    assert_eq!(dap.request("continue", json!({ "threadId": 0 }))["success"], true);
    let output = loop {
        let e = dap.event("output");
        if e["body"]["category"] != "stdout" && e["body"]["category"] != "stderr" {
            break e;
        }
    };
    assert_eq!(output["body"]["output"], "q={'Raises.Quotient' threw an exception of type 'System.DivideByZeroException'} n=5\n", "{output}");
}

/// A call made in the program that throws, under `always`: the throw is the answer, and the
/// exception the program raised is behind its `variablesReference`, to be opened and read.
#[test]
fn a_call_that_throws_in_the_program_is_a_throw_with_its_exception_to_open() {
    let source = repo_root().join("difftest/corpus/FuncEval/Program.cs");
    let (mut dap, frame) = Dap::launch("FuncEval", "always", vec![json!({ "line": marker_line(&source, "funceval") })]);
    let r = dap.evaluate(frame, "Calls.Throws()", "watch");
    assert_throw(&r, "Calls.Throws()", "System.DllNotFoundException", Some("int"));
    let reference = r["body"]["variablesReference"].as_u64().unwrap();
    assert!(reference > 0, "the program's exception object is offered: {r}");
    let children = dap.request("variables", json!({ "variablesReference": reference }));
    assert_eq!(children["success"], true, "{children}");
    let rows = children["body"]["variables"].as_array().unwrap();
    let message = rows.iter().find(|v| v["name"] == "_message").unwrap_or_else(|| panic!("no _message in {children}"));
    // The runtime's own words: "Unable to load shared library '...'" on Linux and macOS,
    // "Unable to load DLL '...'" on Windows. The library's name is in both.
    assert!(message["value"].as_str().unwrap().contains("Unable to load") && message["value"].as_str().unwrap().contains("'hexdbg_no_such_library'"), "{message}");
    // `namedVariables` on the throw's reference, as on any object's (the user's decision of
    // 2026-10-31): the count of what its expansion lists.
    assert_eq!(r["body"]["namedVariables"], json!(rows.len()), "{r}");
    // A type initializer that throws (2026-10-26): the program's read raises its
    // `TypeInitializationException`, and so does the answer, opening to it.
    let r = dap.evaluate(frame, "Throws.Value", "watch");
    assert_throw(&r, "Throws.Value", "System.TypeInitializationException", Some("int"));
    let opened = dap.request("variables", json!({ "variablesReference": r["body"]["variablesReference"] }));
    let rows = opened["body"]["variables"].as_array().unwrap_or_else(|| panic!("{opened}"));
    assert!(rows.iter().any(|v| v["name"] == "_innerException" && v["value"].as_str().unwrap_or("").contains("InvalidOperationException")), "{opened}");
    // The session is whole, and a refusal is still one.
    let local = dap.evaluate(frame, "local", "watch");
    assert_eq!((local["success"].clone(), local["body"]["result"].clone()), (json!(true), json!("1")), "{local}");
    assert!(local["body"].get("presentationHint").is_none(), "{local}");
}

/// Under `onRequest` an implicit read of a value a call away is an *offer* -- a lazy node
/// for a call not yet made -- and stays one, whatever the call would do. Taking the offer
/// makes the call, and what it threw is that request's answer; the Debug Console's own
/// request makes it at once.
#[test]
fn an_offer_stays_an_offer_and_taking_it_answers_the_throw() {
    let source = repo_root().join("difftest/corpus/FuncEval/Program.cs");
    let (mut dap, frame) = Dap::launch("FuncEval", "onRequest", vec![json!({ "line": marker_line(&source, "funceval") })]);
    // A throw is doubted as a value is: `Holder.Label` reads null because its initializer
    // may not have run, so the null the call goes through may not be the program's. Offered,
    // not answered as a NullReferenceException; the expansion runs the initializer.
    let doubted = dap.evaluate(frame, "Holder.Label.ToString()", "watch");
    assert_eq!(doubted["success"], true, "{doubted}");
    assert_eq!(doubted["body"]["presentationHint"], json!({ "lazy": true }), "{doubted}");
    let truth = dap.request("variables", json!({ "variablesReference": doubted["body"]["variablesReference"] }));
    assert_eq!(truth["body"]["variables"][0]["value"], "\"holder\"", "{truth}");

    let offered = dap.evaluate(frame, "Calls.Throws()", "watch");
    assert_eq!(offered["success"], true, "{offered}");
    assert_eq!(offered["body"]["presentationHint"], json!({ "lazy": true }), "{offered}");
    assert!(offered["body"]["result"].as_str().unwrap().starts_with("<not evaluated: this needs a call"), "{offered}");
    let taken = dap.request("variables", json!({ "variablesReference": offered["body"]["variablesReference"] }));
    let row = &taken["body"]["variables"][0];
    assert_eq!(row["value"], "'Calls.Throws()' threw an exception of type 'System.DllNotFoundException'", "{taken}");
    assert_eq!(row["type"], "int {System.DllNotFoundException}", "{taken}");
    assert_eq!(row["presentationHint"], json!({ "attributes": ["failedEvaluation"] }), "{taken}");
    assert_throw(&dap.evaluate(frame, "Calls.Throws()", "repl"), "Calls.Throws()", "System.DllNotFoundException", Some("int"));
}

/// A lambda the expression wrote, whose body throws (2026-10-26): a throw like any other on
/// the wire, where it was a refusal; a `catch` the program has around the call is still the
/// catch rule's refusal.
#[test]
fn a_lambda_whose_body_throws_is_a_throw_on_the_wire() {
    let source = repo_root().join("difftest/corpus/Linq/Program.cs");
    let (mut dap, frame) = Dap::launch("Linq", "onRequest", vec![json!({ "line": marker_line(&source, "linq") })]);
    let expression = "people.FindIndex(p => 1 / (p.Age - p.Age) == 0)";
    let r = dap.evaluate(frame, expression, "watch");
    assert_throw(&r, expression, "System.DivideByZeroException", Some("int"));
    assert_eq!(r["body"]["variablesReference"], 0, "raised by the evaluation, so no object: {r}");
    assert_refusal(&dap.evaluate(frame, "youngest.Apply(p => p.Age / (p.Age - 27))", "watch"), "the lambda failed inside a try block");
}

/// A property row whose getter throws, over the wire (2026-10-26): the row's full expression
/// and the exception's type as its value, the type as its type, and
/// `presentationHint.attributes: ["failedEvaluation"]`, as Visual Studio shows such a row
/// (Roslyn's `ResultProvider`, `Resources.ExceptionThrown`). Under `always` the getter that
/// needs a call made in the program (`Loaded`) is the program's exception, to be opened;
/// under `onRequest` it is offered (`lazy`), and the interpreted ones are throws already.
#[test]
fn a_property_row_whose_getter_throws_is_a_failed_evaluation_on_the_wire() {
    let source = repo_root().join("difftest/corpus/Members/Program.cs");
    for mode in ["always", "onRequest"] {
        let (mut dap, frame) = Dap::launch("Members", mode, vec![json!({ "line": marker_line(&source, "members") })]);
        let scopes = dap.request("scopes", json!({ "frameId": frame }));
        let locals = rows_of(&mut dap, &scopes["body"]["scopes"][0]["variablesReference"]);
        let raised = named(&locals, "raised")["variablesReference"].clone();
        let getters = named(&rows_of(&mut dap, &raised), "Getters")["variablesReference"].clone();
        let rows = rows_of(&mut dap, &getters);
        let refused = named(&rows, "Refused");
        assert_eq!(refused["value"], "'raised.Getters.Refused' threw an exception of type 'System.InvalidOperationException'", "{mode}: {refused}");
        assert_eq!(refused["type"], "int {System.InvalidOperationException}", "{mode}: {refused}");
        assert_eq!(refused["presentationHint"], json!({ "attributes": ["failedEvaluation"] }), "{mode}: {refused}");
        let loaded = named(&rows, "Loaded");
        if mode == "onRequest" {
            assert_eq!(loaded["presentationHint"], json!({ "lazy": true }), "an offer stays an offer: {loaded}");
            continue;
        }
        assert_eq!(loaded["value"], "'raised.Getters.Loaded' threw an exception of type 'System.DllNotFoundException'", "{loaded}");
        assert_eq!(loaded["presentationHint"], json!({ "attributes": ["failedEvaluation"] }), "{loaded}");
        let exception = rows_of(&mut dap, &loaded["variablesReference"]);
        assert!(named(&exception, "_message")["value"].as_str().unwrap().contains("hexdbg-no-such-library"), "{exception:?}");
        assert_eq!(loaded["namedVariables"], json!(exception.len()), "a row's throw counts its exception's rows: {loaded}");
        assert_eq!(loaded["type"], "int {System.DllNotFoundException}", "{loaded}");
    }
}

/// A getter the interpreter runs alone that throws (the user's decision (g) of 2026-10-31,
/// "build the object"): where the eval policy allows a call into the program -- `always`, or
/// `onRequest` on the user's request -- the exception is made in the program and the answer
/// opens to it as to one the program raised. `Refused` constructs its exception, so the made
/// object carries the interpreted constructor's fields (its message, `getter refused`);
/// `Quotient` divides by zero, which the interpreter raises in the runtime's place, so the
/// made object is the type's own `new DivideByZeroException()`, whose message is the runtime's
/// text for the raise. An implicit read under `onRequest` makes nothing, and the throw keeps
/// no object (the shape before); `never` makes nothing anywhere.
#[test]
fn a_getter_the_interpreter_runs_alone_opens_to_an_exception_made_in_the_program() {
    let source = repo_root().join("difftest/corpus/Members/Program.cs");
    let messages = [
        ("Refused", "System.InvalidOperationException", "\"getter refused\""),
        ("Quotient", "System.DivideByZeroException", "\"Attempted to divide by zero.\""),
    ];
    for mode in ["always", "onRequest", "never"] {
        let (mut dap, frame) = Dap::launch("Members", mode, vec![json!({ "line": marker_line(&source, "members") })]);
        let scopes = dap.request("scopes", json!({ "frameId": frame }));
        let locals = rows_of(&mut dap, &scopes["body"]["scopes"][0]["variablesReference"]);
        let raised = named(&locals, "raised")["variablesReference"].clone();
        let getters = named(&rows_of(&mut dap, &raised), "Getters")["variablesReference"].clone();
        let rows = rows_of(&mut dap, &getters);
        for (name, exception, message) in messages {
            let row = named(&rows, name).clone();
            assert_eq!(row["value"], format!("'raised.Getters.{name}' threw an exception of type '{exception}'"), "{mode}: {row}");
            assert_eq!(row["type"], format!("int {{{exception}}}"), "{mode}: {row}");
            assert_eq!(row["presentationHint"], json!({ "attributes": ["failedEvaluation"] }), "{mode}: {row}");
            if mode == "always" {
                let opened = rows_of(&mut dap, &row["variablesReference"]);
                assert_eq!(named(&opened, "_message")["value"], message, "{mode} {name}: {opened:?}");
                assert_eq!(row["namedVariables"], json!(opened.len()), "{mode}: {row}");
            } else {
                // A listing is not a request under `onRequest`, and `never` makes no call.
                assert_eq!(row["variablesReference"], 0, "{mode}: nothing is made for an implicit read: {row}");
                assert!(row.get("namedVariables").is_none(), "{mode}: {row}");
            }
            // The Debug Console's own request: made under `onRequest` too, never under `never`.
            let expression = format!("raised.Getters.{name}");
            let r = dap.evaluate(frame, &expression, "repl");
            assert_throw(&r, &expression, exception, Some("int"));
            if mode == "never" {
                assert_eq!(r["body"]["variablesReference"], 0, "never makes no call: {r}");
                continue;
            }
            let opened = rows_of(&mut dap, &r["body"]["variablesReference"]);
            assert_eq!(named(&opened, "_message")["value"], message, "{mode} {name}: {opened:?}");
            assert_eq!(r["body"]["namedVariables"], json!(opened.len()), "{mode}: {r}");
            // A hover is implicit: under `onRequest` it makes nothing.
            if mode == "onRequest" {
                let hover = dap.evaluate(frame, &expression, "hover");
                assert_eq!(hover["body"]["variablesReference"], 0, "{mode}: {hover}");
            }
        }
    }
}
