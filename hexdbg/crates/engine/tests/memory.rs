//! A value's bytes: the `memoryReference` a variable carries, `readMemory` and
//! `writeMemory`, on `difftest/corpus/Memory`. Neither oracle implements them (netcoredbg
//! and sharpdbg advertise neither capability), so this file and the VS Code smoke test are
//! the evidence. Every read is checked byte for byte against what the program put there,
//! and every write the engine accepts is checked by the program printing what it holds.
//!
//! Needs `dotnet` and dbgshim (NuGet `Microsoft.Diagnostics.DbgShim.<rid>`); fails rather
//! than skips without them.

mod common;

use std::sync::mpsc::Receiver;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use common::{built, marker_line, repo_root, var, variables, wait_stopped};
use engine::{DebugEvent, Engine, Error, EvalContext, LaunchConfig, LineBreakpoint, MemoryRead, Reply, Request, StopReason, Variable};

const WAIT: Duration = Duration::from_secs(60);

/// One debuggee at a time: several ICorDebug instances in one test process crash it
/// (`gates.rs`, 2026-09-25, not re-derived here).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn frames(engine: &Engine, thread_id: u32) -> Vec<u32> {
    let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 2 }).unwrap() else { panic!() };
    frames.iter().map(|f| f.id).collect()
}

fn locals(engine: &Engine, frame_id: u32) -> Vec<Variable> {
    let Reply::Scopes(scopes) = engine.request(Request::Scopes { frame_id }).unwrap() else { panic!() };
    variables(engine, scopes[0].reference)
}

fn evaluate(engine: &Engine, frame_id: u32, expression: &str) -> Variable {
    match engine.request(Request::Evaluate { expression: expression.into(), frame_id: Some(frame_id), context: EvalContext::Watch }) {
        Ok(Reply::Evaluate(v)) => v,
        other => panic!("evaluate {expression}: {other:?}"),
    }
}

fn address(v: &Variable) -> u64 {
    v.memory_reference.unwrap_or_else(|| panic!("{} has no memory reference: {v:?}", v.name))
}

fn read(engine: &Engine, address: u64, offset: i64, count: u64) -> MemoryRead {
    match engine.request(Request::ReadMemory { address, offset, count }) {
        Ok(Reply::Memory(m)) => m,
        other => panic!("readMemory 0x{address:x}{offset:+}: {other:?}"),
    }
}

/// Bytes that must read back whole.
fn bytes(engine: &Engine, address: u64, offset: i64, count: u64) -> Vec<u8> {
    let m = read(engine, address, offset, count);
    assert_eq!((m.unreadable, m.data.len() as u64), (0, count), "all of 0x{address:x}{offset:+} reads");
    m.data
}

fn write(engine: &Engine, address: u64, offset: i64, data: &[u8]) -> engine::Result<Reply> {
    engine.request(Request::WriteMemory { address, offset, data: data.to_vec() })
}

fn written(engine: &Engine, address: u64, offset: i64, data: &[u8]) {
    match write(engine, address, offset, data) {
        Ok(Reply::Written { address: at, bytes }) => assert_eq!((at, bytes), (address.wrapping_add_signed(offset), data.len())),
        other => panic!("writeMemory 0x{address:x}{offset:+} was not made: {other:?}"),
    }
}

fn refused(engine: &Engine, address: u64, offset: i64, data: &[u8]) -> String {
    let before = read(engine, address, offset, data.len() as u64);
    let message = match write(engine, address, offset, data) {
        Err(Error::Message(m)) => m,
        other => panic!("writeMemory 0x{address:x}{offset:+} was not refused: {other:?}"),
    };
    eprintln!("refused: {message}");
    assert_eq!(read(engine, address, offset, data.len() as u64), before, "a refused write changes nothing");
    message
}

/// Run to the end, collecting what the program printed.
fn printed_to_exit(engine: &Engine, events: &Receiver<DebugEvent>) -> String {
    engine.request(Request::Continue).unwrap();
    let deadline = Instant::now() + WAIT;
    let mut out = String::new();
    loop {
        let left = deadline.checked_duration_since(Instant::now()).expect("timed out waiting for exit");
        match events.recv_timeout(left).expect("engine event") {
            DebugEvent::Output(chunk) => out.push_str(&chunk.text),
            DebugEvent::Stopped { reason, .. } => panic!("unexpected stop {reason:?}"),
            DebugEvent::Terminated => return out,
            _ => {}
        }
    }
}

#[test]
fn memory_references_read_and_write_a_values_bytes() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let dll = built("Memory");
    let source = repo_root().join("difftest/corpus/Memory/Program.cs");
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
            func_eval: Default::default(),
        }))
        .expect("launch");
    let breakpoints = ["by_ref", "look"].iter().map(|name| LineBreakpoint { line: marker_line(&source, name), ..Default::default() }).collect();
    let Reply::Breakpoints(statuses) = engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints }).unwrap() else { panic!() };
    assert!(statuses.iter().all(|s| s.verified), "{statuses:?}");
    engine.request(Request::ConfigurationDone).unwrap();

    // 1. A `ref` parameter's reference is the home of the local it refers to.
    let (reason, tid) = wait_stopped(&events, WAIT);
    assert_eq!(reason, StopReason::Breakpoint(vec![statuses[0].id]));
    let ids = frames(&engine, tid);
    let value = address(var(&locals(&engine, ids[0]), "value"));
    let caller = locals(&engine, ids[1]);
    assert_eq!(value, address(var(&caller, "count")), "`ref count` refers to `count`'s home");
    assert_eq!(bytes(&engine, value, 0, 4), [4, 3, 2, 1]);

    engine.request(Request::Continue).unwrap();
    let (reason, tid) = wait_stopped(&events, WAIT);
    assert_eq!(reason, StopReason::Breakpoint(vec![statuses[1].id]));
    let frame = frames(&engine, tid)[0];
    let vars = locals(&engine, frame);
    let at = |name: &str| address(var(&vars, name));

    // 2. Reads, each exactly what the program put there. An array's reference is its first
    //    element, with the length in the 8 bytes before it (4, padded, on 64-bit).
    let numbers = at("numbers");
    assert_eq!(bytes(&engine, numbers, 0, 12), [1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0]);
    assert_eq!(bytes(&engine, numbers, -8, 8), [3, 0, 0, 0, 0, 0, 0, 0]);
    // An empty array's is where its first element would be.
    assert_eq!(bytes(&engine, at("none"), -8, 8), [0; 8]);
    // A string's is its first character, UTF-16, with its length before it.
    assert_eq!(bytes(&engine, at("text"), -4, 8), [2, 0, 0, 0, b'h', 0, b'i', 0]);
    // A struct's, a primitive's and an enum's is its home.
    assert_eq!(bytes(&engine, at("point"), 0, 8), [1, 0, 0, 0, 2, 0, 0, 0]);
    assert_eq!(bytes(&engine, at("count"), 0, 4), [4, 3, 2, 1]);
    assert_eq!(bytes(&engine, at("shade"), 0, 2), [2, 1]);
    assert_eq!(bytes(&engine, at("points"), 0, 8), [5, 0, 0, 0, 6, 0, 0, 0]);
    // An object's is its start, the method table pointer; a field's is the field.
    let holder = at("holder");
    assert_ne!(bytes(&engine, holder, 0, 8), [0; 8], "a method table pointer");
    let fields = variables(&engine, var(&vars, "holder").reference);
    let count_field = address(var(&fields, "Count"));
    assert!(count_field > holder && count_field < holder + 64, "the field is inside the object");
    assert_eq!(bytes(&engine, count_field, 0, 4), [7, 0, 0, 0]);
    assert_eq!(bytes(&engine, address(var(&fields, "Wide")), 0, 8), [0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11]);
    // A box is an object too: the value after its method table pointer.
    assert_eq!(bytes(&engine, at("boxed"), 8, 4), [42, 0, 0, 0]);
    // A pointer's is what it points at.
    assert_eq!(at("pointer"), at("count"));
    // A function pointer is shown as the address it holds, under the type C# writes
    // (it read `{nint}`, typed `nint`, with no address).
    let entry = var(&vars, "entry");
    assert_eq!(entry.type_name, "delegate*<int, int>");
    assert!(entry.value.starts_with("0x") && entry.value.len() == 18 && entry.value != "0x0000000000000000", "{}", entry.value);
    // Null has none.
    assert_eq!(var(&vars, "nothing").memory_reference, None);
    // An evaluation answers the same addresses, and an element is where it is.
    assert_eq!(address(&evaluate(&engine, frame, "numbers")), numbers);
    assert_eq!(address(&evaluate(&engine, frame, "numbers[1]")), numbers + 4);
    // A value the debugger computed is nowhere in the program.
    assert_eq!(evaluate(&engine, frame, "count + 1").memory_reference, None);

    // Unreadable memory is reported, not invented; a read of nothing is empty.
    assert_eq!(read(&engine, 0x10, 0, 16), MemoryRead { address: 0x10, data: vec![], unreadable: 16 });
    assert_eq!(read(&engine, numbers, 0, 0), MemoryRead { address: numbers, data: vec![], unreadable: 0 });
    assert!(engine.request(Request::ReadMemory { address: numbers, offset: 0, count: 1 << 30 }).is_err(), "a gigabyte is refused, not allocated");

    // 3. Writes: only bytes that hold no object reference and no runtime header.
    written(&engine, numbers, 4, &[9, 0, 0, 0]);
    assert_eq!(evaluate(&engine, frame, "numbers[1]").value, "9", "a read after the write sees it");
    written(&engine, at("count"), 0, &[5, 0, 0, 0]);
    written(&engine, at("point"), 4, &[8, 0, 0, 0]);
    written(&engine, at("shade"), 0, &[1, 0]);
    written(&engine, at("points"), 0, &[7, 0, 0, 0]);
    written(&engine, count_field, 0, &[99, 0, 0, 0]);
    assert_eq!(var(&variables(&engine, var(&locals(&engine, frame), "holder").reference), "Count").value, "99");

    let why = refused(&engine, at("text"), 0, &[b'y', 0]);
    assert!(why.contains("immutable") && why.contains("interned"), "{why}");
    let why = refused(&engine, at("words"), 0, &[0; 8]);
    assert!(why.contains("references"), "{why}");
    let why = refused(&engine, at("tagged"), 0, &[0; 4]);
    assert!(why.contains("object reference"), "{why}");
    let why = refused(&engine, holder, 0, &[0; 8]);
    assert!(why.contains("method table"), "{why}");
    let why = refused(&engine, numbers, 8, &[0; 8]);
    assert!(why.contains("past the end"), "{why}");
    let why = refused(&engine, numbers, -8, &[9, 0, 0, 0]);
    assert!(why.contains("method table"), "the length is the array's header: {why}");
    let why = refused(&engine, 0x10, 0, &[0]);
    assert!(why.contains("not inside a value this stop has shown"), "{why}");

    // 4. Once the program runs code for an evaluation, no address handed out before it can
    //    be written through: the GC may have moved what it named. Read again, it can.
    let made = engine.request(Request::SetExpression { expression: "text".into(), value: "\"yo\"".into(), frame_id: Some(frame) });
    assert!(matches!(made, Ok(Reply::Evaluate(ref v)) if v.value == "\"yo\""), "a new string is made in the program: {made:?}");
    let why = refused(&engine, numbers, 8, &[4, 0, 0, 0]);
    assert!(why.contains("has run code for an evaluation"), "{why}");
    let numbers = address(var(&locals(&engine, frame), "numbers"));
    written(&engine, numbers, 8, &[4, 0, 0, 0]);

    let out = printed_to_exit(&engine, &events);
    assert!(
        out.contains("[memory] numbers=1,9,4 count=5 point=1,8 holder=99 shade=1 text=yo points=7 tagged=4 boxed=42 none=0 words=2 pointed=True"),
        "the program holds what was written: {out}"
    );
}
