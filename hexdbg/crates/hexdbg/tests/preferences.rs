//! The preference settings the protocol layer reads or carries (`engine::Preferences`,
//! 2026-11-01), off the DAP wire: each test sets the non-default side in the launch
//! configuration and fails if the setting is ignored. The defaults are the recorded answers
//! and are what `throws.rs`, `vscode-smoke` and difftest already hold the adapter to.
//!
//! Needs `dotnet` and dbgshim, as the engine's live tests do; fails rather than skips.

mod support;

use serde_json::{json, Value};
use support::{line_containing, marker_line, named, repo_root, rows_of, Dap};

const CONDITION_FAILED: &str = "The condition for a breakpoint failed to execute. The condition was 'Raises.Quotient == 1'. \
     The error returned was ''Raises.Quotient' threw an exception of type 'System.DivideByZeroException''.";

fn basics() -> std::path::PathBuf {
    repo_root().join("difftest/corpus/Basics/Program.cs")
}

/// The console lines the adapter wrote so far.
fn console(dap: &Dap) -> Vec<String> {
    dap.events.iter().filter(|e| e["event"] == "output" && e["body"]["category"] == "console").filter_map(|e| e["body"]["output"].as_str().map(str::to_string)).collect()
}

/// `throwTypeFormat: "thrown"`: a throw's `type` is the exception's alone, for an evaluation
/// and for a property row whose getter throws, where the default is Visual Studio's
/// `declared {thrown}` (decision (b)).
#[test]
fn a_throws_type_can_be_the_exceptions_alone() {
    let source = repo_root().join("difftest/corpus/Members/Program.cs");
    let (mut dap, frame, _) = Dap::launch_with("Members", json!({}), json!({ "funcEval": "always", "throwTypeFormat": "thrown" }), vec![json!({ "line": marker_line(&source, "members") })]);
    let r = dap.evaluate(frame, "raised.Getters.Quotient", "repl");
    assert_eq!(r["success"], true, "{r}");
    assert_eq!(r["body"]["result"], "'raised.Getters.Quotient' threw an exception of type 'System.DivideByZeroException'", "{r}");
    assert_eq!(r["body"]["type"], "System.DivideByZeroException", "the exception's type alone, not 'int {{...}}': {r}");
    let scopes = dap.request("scopes", json!({ "frameId": frame }));
    let locals = rows_of(&mut dap, &scopes["body"]["scopes"][0]["variablesReference"]);
    let raised = named(&locals, "raised")["variablesReference"].clone();
    let getters = named(&rows_of(&mut dap, &raised), "Getters")["variablesReference"].clone();
    let rows = rows_of(&mut dap, &getters);
    assert_eq!(named(&rows, "Refused")["type"], "System.InvalidOperationException", "{rows:?}");
}

/// `funcEvalMakeExceptions: false`: under `always`, where decision (g) makes an exception in
/// the program for a getter the interpreter ran alone, nothing is made -- the throw is
/// answered the same and has no object, a row and the Debug Console's request alike.
#[test]
fn no_exception_object_is_made_when_turned_off() {
    let source = repo_root().join("difftest/corpus/Members/Program.cs");
    let (mut dap, frame, _) = Dap::launch_with("Members", json!({}), json!({ "funcEval": "always", "funcEvalMakeExceptions": false }), vec![json!({ "line": marker_line(&source, "members") })]);
    let scopes = dap.request("scopes", json!({ "frameId": frame }));
    let locals = rows_of(&mut dap, &scopes["body"]["scopes"][0]["variablesReference"]);
    let raised = named(&locals, "raised")["variablesReference"].clone();
    let getters = named(&rows_of(&mut dap, &raised), "Getters")["variablesReference"].clone();
    let rows = rows_of(&mut dap, &getters);
    for (name, exception) in [("Refused", "System.InvalidOperationException"), ("Quotient", "System.DivideByZeroException")] {
        let row = named(&rows, name);
        assert_eq!(row["value"], format!("'raised.Getters.{name}' threw an exception of type '{exception}'"), "{row}");
        assert_eq!(row["variablesReference"], 0, "no object made: {row}");
        let r = dap.evaluate(frame, &format!("raised.Getters.{name}"), "repl");
        assert_eq!((r["success"].clone(), r["body"]["type"].clone()), (json!(true), json!(format!("int {{{exception}}}"))), "{r}");
        assert_eq!(r["body"]["variablesReference"], 0, "no object made: {r}");
    }
}

/// `logging.failedBreakpointConditions: true`: a condition that throws is also written to
/// the Debug Console, vsdbg's sentence (vscode-csharp#2683), as well as on the breakpoint;
/// by default the breakpoint is the only place (decision (a)).
#[test]
fn a_failed_condition_is_written_to_the_console_when_asked() {
    let call = line_containing(&basics(), "Probe(numbers, names, lookup, chain, text, flag, ratio, missing);");
    let (dap, _, _) = Dap::launch_with("Basics", json!({}), json!({ "logging": { "failedBreakpointConditions": true } }), vec![json!({ "line": call, "condition": "Raises.Quotient == 1" })]);
    let said = dap.events.iter().find(|e| e["event"] == "breakpoint" && e["body"]["breakpoint"]["message"].as_str().is_some_and(|m| m.contains("condition"))).cloned();
    assert_eq!(said.as_ref().map(|e| e["body"]["breakpoint"]["message"].clone()), Some(json!(CONDITION_FAILED)), "the breakpoint says it either way");
    assert!(console(&dap).contains(&format!("{CONDITION_FAILED}\n")), "{:?}", console(&dap));
    drop(dap);
    let (dap, _, _) = Dap::launch_with("Basics", json!({}), json!({}), vec![json!({ "line": call, "condition": "Raises.Quotient == 1" })]);
    assert!(!console(&dap).iter().any(|l| l.contains("failed to execute")), "the default writes no console line: {:?}", console(&dap));
}

/// `enableWriteMemory: false`: the capability `initialize` offered is withdrawn by a
/// `capabilities` event at the launch, and a `writeMemory` sent anyway is refused; reading
/// is unchanged.
#[test]
fn write_memory_can_be_withdrawn() {
    let (mut dap, frame, initialized) = Dap::launch_with("Basics", json!({ "supportsMemoryReferences": true }), json!({ "enableWriteMemory": false }), vec![json!({ "line": marker_line(&basics(), "probe") })]);
    assert_eq!(initialized["body"]["supportsWriteMemoryRequest"], true, "offered before the configuration is known");
    let withdrawn = dap.events.iter().find(|e| e["event"] == "capabilities").cloned();
    assert_eq!(withdrawn.map(|e| e["body"]["capabilities"].clone()), Some(json!({ "supportsWriteMemoryRequest": false })));
    let ratio = dap.evaluate(frame, "ratio", "watch");
    let reference = ratio["body"]["memoryReference"].clone();
    assert!(reference.is_string(), "{ratio}");
    let read = dap.request("readMemory", json!({ "memoryReference": reference, "count": 8 }));
    assert_eq!(read["success"], true, "{read}");
    // 2.0 as a little-endian double.
    let wrote = dap.request("writeMemory", json!({ "memoryReference": reference, "data": "AAAAAAAAAEA=" }));
    assert_eq!(wrote["success"], false, "{wrote}");
    assert_eq!(wrote["message"], "writeMemory is turned off for this session (enableWriteMemory)", "{wrote}");
    assert_eq!(dap.evaluate(frame, "ratio", "watch")["body"]["result"], "1.5");
}

/// The `setExpression` answer for `target := value`, as the reference for what the Debug
/// Console's assignment must answer.
fn set_expression(dap: &mut Dap, frame: u32, target: &str, value: &str) -> Value {
    dap.request("setExpression", json!({ "expression": target, "value": value, "frameId": frame }))
}

/// `enableDebugConsoleAssignment: true`: `ratio = 2.5` typed in the Debug Console is
/// `setExpression`'s write, by the same path -- C#'s conversions and the same refusals, word
/// for word -- answered with the value read back; never from a watch or a hover; a compound
/// assignment is not one. By default the same text writes nothing (question 9).
#[test]
fn an_assignment_in_the_debug_console_sets_the_value_when_asked() {
    let probe = vec![json!({ "line": marker_line(&basics(), "probe") })];
    let (mut dap, frame, _) = Dap::launch_with("Basics", json!({}), json!({ "enableDebugConsoleAssignment": true }), probe.clone());
    let r = dap.evaluate(frame, "ratio = 2.5", "repl");
    assert_eq!((r["success"].clone(), r["body"]["result"].clone(), r["body"]["type"].clone()), (json!(true), json!("2.5"), json!("double")), "{r}");
    assert_eq!(dap.evaluate(frame, "ratio", "watch")["body"]["result"], "2.5");
    let r = dap.evaluate(frame, "numbers[0] = numbers[2] * 2", "repl");
    assert_eq!(r["body"]["result"], "8", "{r}");
    assert_eq!(dap.evaluate(frame, "numbers[0]", "watch")["body"]["result"], "8");
    // The same refusals as `setExpression`'s, word for word: C#'s conversion rules.
    for (target, value) in [("flag", "1"), ("ratio", "\"x\""), ("text", "5")] {
        let set = set_expression(&mut dap, frame, target, value);
        assert_eq!(set["success"], false, "{set}");
        let typed = dap.evaluate(frame, &format!("{target} = {value}"), "repl");
        assert_eq!((typed["success"].clone(), typed["message"].clone()), (json!(false), set["message"].clone()), "{typed}");
    }
    // Not from a watch or a hover, and not a compound assignment: those are evaluated as before.
    for context in ["watch", "hover"] {
        let _ = dap.evaluate(frame, "ratio = 9", context);
        assert_eq!(dap.evaluate(frame, "ratio", "watch")["body"]["result"], "2.5", "{context} wrote");
    }
    let _ = dap.evaluate(frame, "ratio += 1", "repl");
    assert_eq!(dap.evaluate(frame, "ratio", "watch")["body"]["result"], "2.5", "a compound assignment wrote");
    drop(dap);
    let (mut dap, frame, _) = Dap::launch_with("Basics", json!({}), json!({}), probe);
    let _ = dap.evaluate(frame, "ratio = 2.5", "repl");
    assert_eq!(dap.evaluate(frame, "ratio", "watch")["body"]["result"], "1.5", "the default routes nothing to a write");
}

/// A preference of the wrong shape refuses the launch and says which, as `funcEval` does.
#[test]
fn a_preference_of_the_wrong_shape_refuses_the_launch() {
    let dll = support::built("Basics");
    let mut dap = Dap::start();
    assert_eq!(dap.request("initialize", json!({ "adapterID": "hexdbg" }))["success"], true);
    let refused = dap.request("launch", json!({ "program": dll, "funcEvalCallBudget": "lots" }));
    assert_eq!(refused["success"], false, "{refused}");
    assert_eq!(refused["message"], "funcEvalCallBudget \"lots\" in the launch configuration is not a whole number of calls from 1 to 1000", "{refused}");
}

/// `showRegisters: true`: each frame's scopes gain `Registers` after `Locals`, with DAP's
/// `presentationHint: "registers"`; its rows are hex, an address carries a `memoryReference`
/// a `readMemory` takes, and a caller's set is marked `hexdbgPartial` and named so. A register
/// is not set. By default the scopes are `Locals` alone, with no hint, as before.
#[test]
fn a_registers_scope_is_offered_when_asked() {
    let source = repo_root().join("difftest/corpus/Disasm/Program.cs");
    let add = vec![json!({ "line": marker_line(&source, "add") })];
    let (mut dap, frame, _) = Dap::launch_with("Disasm", json!({ "supportsMemoryReferences": true }), json!({ "showRegisters": true }), add.clone());
    let scopes = dap.request("scopes", json!({ "frameId": frame }));
    let listed = scopes["body"]["scopes"].as_array().unwrap().clone();
    assert_eq!(listed.len(), 2, "{scopes}");
    assert_eq!(listed[0]["name"], "Locals");
    assert!(listed[0].get("presentationHint").is_none(), "Locals is as it was: {scopes}");
    let registers = &listed[1];
    assert_eq!((registers["name"].clone(), registers["presentationHint"].clone()), (json!("Registers"), json!("registers")), "{scopes}");
    assert!(registers.get("hexdbgPartial").is_none(), "the leaf's set is whole: {scopes}");
    let rows = rows_of(&mut dap, &registers["variablesReference"]);
    assert_eq!(rows.len() as u64, registers["namedVariables"].as_u64().unwrap());
    let (pc, sp) = if cfg!(target_arch = "x86_64") { ("rip", "rsp") } else { ("pc", "sp") };
    // The stopped thread's top two frames: the one whose top frame is `frame`.
    let threads = dap.request("threads", json!({}))["body"]["threads"].as_array().unwrap().clone();
    let frames = threads
        .iter()
        .map(|t| dap.request("stackTrace", json!({ "threadId": t["id"], "startFrame": 0, "levels": 2 }))["body"]["stackFrames"].as_array().cloned().unwrap_or_default())
        .find(|f| f.first().is_some_and(|top| top["id"] == frame))
        .expect("the stopped thread");
    let ip = frames[0]["instructionPointerReference"].as_str().unwrap();
    let pc_row = named(&rows, pc);
    assert_eq!(u64::from_str_radix(pc_row["value"].as_str().unwrap().trim_start_matches("0x"), 16).unwrap(), u64::from_str_radix(ip.trim_start_matches("0x"), 16).unwrap(), "{pc_row} vs {ip}");
    assert_eq!(pc_row["value"].as_str().unwrap().len(), 18, "0x and sixteen digits: {pc_row}");
    let read = dap.request("readMemory", json!({ "memoryReference": named(&rows, sp)["memoryReference"], "count": 16 }));
    assert_eq!(read["success"], true, "{read}");
    assert!(read["body"].get("unreadableBytes").is_none() && read["body"]["data"].as_str().is_some_and(|d| d.len() == 24), "the stack reads, all 16 bytes: {read}");
    // The client's hex toggle changes nothing: a register is hex already.
    let hex = dap.request("variables", json!({ "variablesReference": registers["variablesReference"], "format": { "hex": true } }));
    assert_eq!(hex["body"]["variables"].as_array().unwrap()[0]["value"], rows[0]["value"]);
    let set = dap.request("setVariable", json!({ "variablesReference": registers["variablesReference"], "name": sp, "value": "0" }));
    assert_eq!((set["success"].clone(), set["message"].clone()), (json!(false), json!(format!("'{sp}' is a register, and this version of hexdbg does not set registers"))), "{set}");
    // The caller's: partial, and said so twice -- for a person and for a program.
    let caller = dap.request("scopes", json!({ "frameId": frames[1]["id"] }));
    let caller = &caller["body"]["scopes"][1];
    assert_eq!((caller["name"].clone(), caller["presentationHint"].clone(), caller["hexdbgPartial"].clone()), (json!("Registers (partial)"), json!("registers"), json!(true)), "{caller}");
    let caller_rows = rows_of(&mut dap, &caller["variablesReference"]);
    assert!(caller_rows.iter().all(|r| !["rax", "rcx", "x0", "x1", "lr", "cpsr", "eflags"].contains(&r["name"].as_str().unwrap())), "{caller_rows:?}");
    drop(dap);

    let (mut dap, frame, _) = Dap::launch_with("Disasm", json!({ "supportsMemoryReferences": true }), json!({}), add);
    let scopes = dap.request("scopes", json!({ "frameId": frame }));
    assert_eq!(scopes["body"]["scopes"].as_array().unwrap().len(), 1, "by default, Locals alone: {scopes}");
    assert!(scopes["body"]["scopes"][0].get("presentationHint").is_none(), "{scopes}");
}
