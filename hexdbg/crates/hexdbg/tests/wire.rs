//! What a second DAP client found (2026-12-20): hexdbg-ui's `dap-client`, written against the
//! release binary, read shapes VS Code forgives and a stricter client does not. Each test
//! here is one of them, read off the wire, because the shape is the protocol layer's:
//!
//! - an `evaluate` answer sends `namedVariables` and `indexedVariables` only when there are
//!   some (it sent `null`, which DAP's number type is not);
//! - every address is spelled one way (a frame's `instructionPointerReference` was
//!   `0x10b0c1e88` and `disassemble` wrote the same instruction `0x000000010b0c1e88`);
//! - an `evaluate` answer's `memoryReference` is the variable's, by the same rule.
//!
//! `HEXDBG_BIN` points them at another build (an older one, to see them fail). Needs `dotnet`
//! and dbgshim, as the engine's live tests do; fails rather than skips.

mod support;

use serde_json::{json, Value};
use support::{marker_line, named, repo_root, rows_of, Dap};

fn memory_source() -> std::path::PathBuf {
    repo_root().join("difftest/corpus/Memory/Program.cs")
}

/// `difftest/corpus/Memory` at `look`, with the client's memory references on or off.
fn at_look(memory_references: bool) -> (Dap, u32) {
    let (dap, frame, _) = Dap::launch_with("Memory", json!({ "supportsMemoryReferences": memory_references }), json!({}), vec![json!({ "line": marker_line(&memory_source(), "look") })]);
    (dap, frame)
}

fn locals(dap: &mut Dap, frame: u32) -> Vec<Value> {
    let scopes = dap.request("scopes", json!({ "frameId": frame }));
    let locals = scopes["body"]["scopes"].as_array().unwrap().iter().find(|s| s["name"] == "Locals").cloned().expect("a Locals scope");
    rows_of(dap, &locals["variablesReference"])
}

/// A count field is a number or absent; never `null`, which is neither.
#[track_caller]
fn assert_count_field(body: &Value, field: &str, expected: Option<u64>) {
    let present = body.as_object().unwrap().get(field);
    assert_eq!(present.cloned(), expected.map(|n| json!(n)), "{field} in {body}");
}

#[test]
fn an_evaluate_answer_sends_its_child_counts_only_when_it_has_some() {
    let (mut dap, frame) = at_look(true);
    // A primitive: neither count.
    let count = dap.evaluate(frame, "count", "watch");
    assert_eq!(count["success"], true, "{count}");
    assert_count_field(&count["body"], "namedVariables", None);
    assert_count_field(&count["body"], "indexedVariables", None);
    // An array: its elements are indexed and nothing is named.
    let numbers = dap.evaluate(frame, "numbers", "watch");
    assert_count_field(&numbers["body"], "indexedVariables", Some(3));
    assert_count_field(&numbers["body"], "namedVariables", None);
    // An object: named members, nothing indexed. The count is the listing's.
    let holder = dap.evaluate(frame, "holder", "watch");
    let members = rows_of(&mut dap, &holder["body"]["variablesReference"]).len() as u64;
    assert_count_field(&holder["body"], "namedVariables", Some(members));
    assert_count_field(&holder["body"], "indexedVariables", None);
    // The same rule in the REPL, where a value is computed rather than read.
    let sum = dap.evaluate(frame, "count + 1", "repl");
    assert_eq!(sum["body"]["result"], "16909061", "{sum}");
    assert_count_field(&sum["body"], "namedVariables", None);
    assert_count_field(&sum["body"], "indexedVariables", None);
}

/// One spelling: `0x`, lowercase hex, no leading zeros.
#[track_caller]
fn assert_spelled(address: &Value, what: &str) {
    let text = address.as_str().unwrap_or_else(|| panic!("{what}: {address} is not a string"));
    let digits = text.strip_prefix("0x").unwrap_or_else(|| panic!("{what}: {text} has no 0x"));
    assert!(!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)), "{what}: {text} is not lowercase hex");
    assert!(digits == "0" || !digits.starts_with('0'), "{what}: {text} is padded");
}

#[test]
fn every_address_is_spelled_one_way() {
    let (mut dap, frame) = at_look(true);
    let thread = main_thread(&mut dap);
    let trace = dap.request("stackTrace", json!({ "threadId": thread, "startFrame": 0, "levels": 1 }));
    assert_eq!(trace["body"]["stackFrames"][0]["id"], frame, "{trace}");
    let ip = trace["body"]["stackFrames"][0]["instructionPointerReference"].clone();
    assert_spelled(&ip, "instructionPointerReference");
    // The instruction at the IP, as `disassemble` names it: the same string, so a client that
    // compares the two as text marks the current instruction.
    let rows = dap.request("disassemble", json!({ "memoryReference": ip, "offset": 0, "instructionOffset": -4, "instructionCount": 8 }));
    assert_eq!(rows["success"], true, "{rows}");
    let rows = rows["body"]["instructions"].as_array().unwrap().clone();
    for row in &rows {
        assert_spelled(&row["address"], "a disassembled row's address");
    }
    assert_eq!(rows[4]["address"], ip, "the row at offset 0 is the frame's instruction, spelled as the frame spells it: {rows:?}");
    let read = dap.request("readMemory", json!({ "memoryReference": ip, "count": 4 }));
    assert_eq!(read["body"]["address"], ip, "{read}");
    let set = dap.request("setInstructionBreakpoints", json!({ "breakpoints": [{ "instructionReference": rows[5]["address"] }] }));
    assert_eq!(set["body"]["breakpoints"][0]["instructionReference"], rows[5]["address"], "{set}");
    let _ = dap.request("setInstructionBreakpoints", json!({ "breakpoints": [] }));
    for row in locals(&mut dap, frame) {
        if let Some(reference) = row.get("memoryReference") {
            assert_spelled(reference, &format!("{}'s memoryReference", row["name"]));
        }
    }
    let modules = dap.request("modules", json!({}));
    for module in modules["body"]["modules"].as_array().unwrap() {
        if let Some((start, end)) = module["addressRange"].as_str().and_then(|r| r.split_once('-')) {
            assert_spelled(&json!(start), "a module's addressRange start");
            assert_spelled(&json!(end), "a module's addressRange end");
        }
    }
}

/// The thread Memory stops on: its main thread, the first one listed.
fn main_thread(dap: &mut Dap) -> Value {
    let threads = dap.request("threads", json!({}));
    threads["body"]["threads"][0]["id"].clone()
}

#[test]
fn an_evaluate_answer_carries_the_memory_reference_its_variable_does() {
    let (mut dap, frame) = at_look(true);
    let rows = locals(&mut dap, frame);
    let mut compared = 0;
    for row in &rows {
        let name = row["name"].as_str().unwrap();
        let answer = dap.evaluate(frame, name, "watch");
        assert_eq!(answer["success"], true, "{name}: {answer}");
        assert_eq!(answer["body"].get("memoryReference"), row.get("memoryReference"), "{name}: the watch and the Locals row disagree on where the value is");
        compared += usize::from(row.get("memoryReference").is_some());
    }
    assert!(compared >= 8, "most of Memory's locals have bytes to show: {rows:?}");
    // A member, read through a path, is where the member is.
    let holder = named(&rows, "holder").clone();
    let members = rows_of(&mut dap, &holder["variablesReference"]);
    let field = dap.evaluate(frame, "holder.Count", "hover");
    assert_eq!(field["body"].get("memoryReference"), named(&members, "Count").get("memoryReference"), "{field}");
    assert!(field["body"]["memoryReference"].is_string(), "{field}");
    // A computed value has no home in the program, so no reference.
    let sum = dap.evaluate(frame, "count + 1", "watch");
    assert!(sum["body"].get("memoryReference").is_none(), "{sum}");
    drop(dap);
    // And a client that did not say it reads them gets none, here as in a listing.
    let (mut dap, frame) = at_look(false);
    let count = dap.evaluate(frame, "count", "watch");
    assert!(count["body"].get("memoryReference").is_none(), "{count}");
}

/// `evaluateName` on the wire (`engine::Variable::evaluate_name`; the engine's
/// `tests/evaluate_names.rs` sweeps whole trees): a client's "Add to Watch" puts it in a watch,
/// and the watch reads what the row showed.
#[test]
fn a_rows_evaluate_name_is_a_watch_that_reads_the_row() {
    let (mut dap, frame) = at_look(true);
    let rows = locals(&mut dap, frame);
    let mut watched = vec![];
    for row in &rows {
        assert_eq!(row["evaluateName"], row["name"], "a local is its own name: {row}");
        watched.push(row.clone());
    }
    let holder = named(&rows, "holder").clone();
    for row in rows_of(&mut dap, &holder["variablesReference"]) {
        if row["name"] == "Static members" || row["name"] == "Raw View" {
            assert!(row.get("evaluateName").is_none(), "{row}");
            continue;
        }
        assert_eq!(row["evaluateName"], json!(format!("holder.{}", row["name"].as_str().unwrap())), "{row}");
        watched.push(row);
    }
    let numbers = named(&rows, "numbers").clone();
    let elements = rows_of(&mut dap, &numbers["variablesReference"]);
    assert_eq!(elements[1]["evaluateName"], "numbers[1]", "{elements:?}");
    watched.extend(elements);
    for row in watched {
        let expression = row["evaluateName"].as_str().unwrap();
        let answer = dap.evaluate(frame, expression, "watch");
        assert_eq!(answer["success"], true, "{expression}: {answer}");
        assert_eq!((&answer["body"]["result"], &answer["body"]["type"]), (&row["value"], &row["type"]), "{expression}");
    }
}
