//! The JIT's native code: a frame's `instructionPointerReference`, `disassemble`, on
//! `difftest/corpus/Disasm`. Neither oracle implements any of it (netcoredbg and sharpdbg
//! advertise neither `supportsDisassembleRequest` nor `supportsSteppingGranularity` nor
//! `supportsInstructionBreakpoints`), so this file and the VS Code smoke test are the
//! evidence. What is checked against an independent truth: the bytes of every decoded row
//! are the bytes `readMemory` reads at its address, rows tile the method with no gap, the
//! source line of the instruction at the frame's IP is the line the frame reports, and the
//! call in the loop is named `Add` by where it lands.
//!
//! Needs `dotnet` and dbgshim (NuGet `Microsoft.Diagnostics.DbgShim.<rid>`); fails rather
//! than skips without them.

mod common;

use std::sync::mpsc::Receiver;
use std::sync::Mutex;
use std::time::Duration;

use common::{built, marker_line, repo_root, wait_stopped};
use engine::{DebugEvent, Engine, Instruction, InstructionBreakpoint, LaunchConfig, LineBreakpoint, Reply, Request, StackFrame, StepKind, StopReason};

const WAIT: Duration = Duration::from_secs(60);

/// One debuggee at a time: several ICorDebug instances in one test process crash it
/// (`gates.rs`, 2026-09-25, not re-derived here).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn launch(markers: &[&str]) -> (Engine, Receiver<DebugEvent>, Vec<u32>, std::path::PathBuf) {
    let dll = built("Disasm");
    let source = repo_root().join("difftest/corpus/Disasm/Program.cs");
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
    let breakpoints = markers.iter().map(|name| LineBreakpoint { line: marker_line(&source, name), ..Default::default() }).collect();
    let Reply::Breakpoints(statuses) = engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints }).unwrap() else { panic!() };
    assert!(statuses.iter().all(|s| s.verified), "{statuses:?}");
    engine.request(Request::ConfigurationDone).unwrap();
    (engine, events, statuses.iter().map(|s| s.id).collect(), source)
}

fn stack(engine: &Engine, thread_id: u32) -> Vec<StackFrame> {
    let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 0 }).unwrap() else { panic!() };
    frames
}

fn disassemble(engine: &Engine, address: u64, offset: i64, instruction_offset: i64, count: usize) -> Vec<Instruction> {
    match engine.request(Request::Disassemble { address, offset, instruction_offset, count }) {
        Ok(Reply::Disassembly(rows)) => rows,
        other => panic!("disassemble 0x{address:x}{offset:+} [{instruction_offset:+}; {count}]: {other:?}"),
    }
}

fn memory(engine: &Engine, address: u64, count: usize) -> Vec<u8> {
    match engine.request(Request::ReadMemory { address, offset: 0, count: count as u64 }) {
        Ok(Reply::Memory(m)) => m.data,
        other => panic!("readMemory: {other:?}"),
    }
}

fn mnemonic(row: &Instruction) -> &str {
    row.text.split_whitespace().next().unwrap_or("")
}

#[test]
fn disassemble_decodes_the_frames_method_around_its_instruction_pointer() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let (engine, events, ids, source) = launch(&["call"]);
    let call_line = marker_line(&source, "call");
    let (reason, tid) = wait_stopped(&events, WAIT);
    assert_eq!(reason, StopReason::Breakpoint(vec![ids[0]]));

    // 1. Every frame of jitted code carries its native instruction pointer.
    let frames = stack(&engine, tid);
    assert_eq!(frames[0].name, "Disasm.Program.Main()");
    let ip = frames[0].instruction_pointer.expect("the top frame has a native IP");

    // 2. Around it: exactly the rows asked for, row 0 at the IP, its line the frame's.
    let rows = disassemble(&engine, ip, 0, -10, 40);
    assert_eq!(rows.len(), 40);
    let at = &rows[10];
    assert_eq!(at.address, ip, "row 0 is the instruction at the IP");
    assert!(!at.invalid, "{at:?}");
    assert_eq!(at.line, call_line, "the instruction at a line breakpoint is that line's: {at:?}");
    assert!(at.source.as_deref().is_some_and(|s| s.ends_with("Program.cs")), "{at:?}");
    assert_eq!(at.symbol.as_deref(), Some("Disasm.Program.Main()"));
    // The rows tile the code: each starts where the one before ends, and its bytes are the
    // program's.
    for pair in rows.windows(2).filter(|p| !p[0].invalid && !p[1].invalid) {
        assert_eq!(pair[0].address + pair[0].bytes.len() as u64, pair[1].address, "{:?} then {:?}", pair[0], pair[1]);
    }
    for row in rows.iter().filter(|r| !r.invalid) {
        assert_eq!(memory(&engine, row.address, row.bytes.len()), row.bytes, "{row:?}");
    }
    // An offset in bytes moves the anchor: the instruction after the IP, as row 0.
    let next = disassemble(&engine, ip, at.bytes.len() as i64, 0, 1);
    assert_eq!(next[0].address, rows[11].address);
    // A positive instruction offset is the same row counted from the IP.
    assert_eq!(disassemble(&engine, ip, 0, 3, 2), rows[13..15].to_vec());

    // 3. The loop's call to `Add` (jitted by the call before the loop), on the call's line,
    //    named by where it lands; the result stored after it.
    let line_rows: Vec<&Instruction> = rows.iter().filter(|r| r.line == call_line).collect();
    let call = line_rows.iter().position(|r| if cfg!(target_arch = "x86_64") { mnemonic(r) == "call" } else { matches!(mnemonic(r), "bl" | "blr") }).unwrap_or_else(|| panic!("a call on line {call_line}: {line_rows:#?}"));
    // arm64 calls through a register loaded from a cell (measured on osx-arm64), followed
    // back to where the register was built.
    assert!(line_rows[call].text.ends_with("; Disasm.Program.Add(int a, int b)"), "{:?}", line_rows[call]);
    if cfg!(target_arch = "x86_64") {
        assert_eq!(mnemonic(line_rows[call + 1]), "mov", "the result is stored: {:?}", line_rows[call + 1]);
        assert!(line_rows[call + 1].text.contains("eax"), "{:?}", line_rows[call + 1]);
    }

    // 4. Before the method: no method this stop can name, so one `??` row per byte, at
    //    consecutive addresses, up to the method's first instruction -- which is the
    //    method's entry, a push of the frame pointer on x64 and arm64 alike.
    let wide = disassemble(&engine, ip, 0, -400, 401);
    assert_eq!(wide.len(), 401);
    assert_eq!(wide[400].address, ip);
    let first_known = wide.iter().position(|r| !r.invalid).expect("Main's code");
    assert!(first_known > 0, "Main is shorter than 400 instructions, so rows before it are unknown");
    for (i, row) in wide[..first_known].iter().enumerate() {
        assert_eq!((row.text.as_str(), row.bytes.len(), row.symbol.as_deref()), ("??", 0, None), "{row:?}");
        assert_eq!(row.address, wide[first_known].address - (first_known - i) as u64);
    }
    assert!(wide[first_known..].iter().all(|r| !r.invalid && r.symbol.as_deref() == Some("Disasm.Program.Main()")));
    if cfg!(target_arch = "x86_64") {
        assert_eq!(wide[first_known].text, "push rbp", "{:?}", wide[first_known]);
    }

    // 5. Nothing at all known: every row unknown, still exactly the count.
    let nowhere = disassemble(&engine, 0x10, 0, -2, 5);
    assert_eq!(nowhere.iter().map(|r| (r.address, r.invalid)).collect::<Vec<_>>(), [(0xE, true), (0xF, true), (0x10, true), (0x11, true), (0x12, true)]);

    let _ = engine.request(Request::Disconnect { terminate: true });
}

#[test]
fn an_instruction_breakpoint_stops_mid_line_at_its_instruction() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let (engine, events, ids, source) = launch(&["call"]);
    let (_, tid) = wait_stopped(&events, WAIT);
    let ip = stack(&engine, tid)[0].instruction_pointer.unwrap();
    let rows = disassemble(&engine, ip, 0, 0, 12);
    let call = rows.iter().find(|r| r.text.contains("Add(")).expect("the call to Add").clone();
    assert_ne!(call.address, ip, "the call is mid-line, where no line breakpoint goes");

    let set = |addresses: &[u64]| match engine.request(Request::SetInstructionBreakpoints(addresses.iter().map(|&address| InstructionBreakpoint { address, ..Default::default() }).collect())) {
        Ok(Reply::Breakpoints(statuses)) => statuses,
        other => panic!("setInstructionBreakpoints: {other:?}"),
    };
    // Only an instruction's first byte, in code this stop can name.
    let statuses = set(&[call.address, call.address + 1, 0x10]);
    assert!(statuses[0].verified, "{statuses:?}");
    assert!(!statuses[1].verified && statuses[1].message.as_deref().is_some_and(|m| m.contains("not the first byte of an instruction")), "{statuses:?}");
    assert!(!statuses[2].verified && statuses[2].message.as_deref().is_some_and(|m| m.contains("not in the code of a method")), "{statuses:?}");
    let id = statuses[0].id;
    assert!(!ids.contains(&id), "one id space with the line breakpoints");

    // The same pass: on from the line's start to the call.
    engine.request(Request::Continue).unwrap();
    let (reason, tid) = wait_stopped(&events, WAIT);
    assert_eq!(reason, StopReason::InstructionBreakpoint(vec![id]));
    let top = &stack(&engine, tid)[0];
    assert_eq!((top.name.as_str(), top.instruction_pointer, top.line), ("Disasm.Program.Main()", Some(call.address), marker_line(&source, "call")));

    // Re-set, the same address keeps its id; with the line breakpoint gone the next pass
    // stops at the call alone.
    assert_eq!(set(&[call.address])[0].id, id);
    let Reply::Breakpoints(_) = engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![] }).unwrap() else { panic!() };
    engine.request(Request::Continue).unwrap();
    let (reason, _) = wait_stopped(&events, WAIT);
    assert_eq!(reason, StopReason::InstructionBreakpoint(vec![id]));

    // Cleared: the program runs to its end.
    assert!(set(&[]).is_empty());
    engine.request(Request::Continue).unwrap();
    let (code, _) = common::wait_exit(&events, WAIT);
    assert_eq!(code, 0);
}

fn step(engine: &Engine, events: &Receiver<DebugEvent>, kind: StepKind, thread_id: u32) -> Vec<StackFrame> {
    engine.request(Request::StepInstruction { kind, thread_id }).expect("step by instruction");
    let (reason, tid) = wait_stopped(events, WAIT);
    assert_eq!((reason, tid), (StopReason::Step, thread_id));
    stack(engine, tid)
}

#[test]
fn a_step_by_instruction_moves_the_ip_one_instruction() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let (engine, events, _, _) = launch(&["call"]);
    let (_, tid) = wait_stopped(&events, WAIT);
    let ip = stack(&engine, tid)[0].instruction_pointer.unwrap();
    let rows = disassemble(&engine, ip, 0, 0, 12);
    let call = rows.iter().position(|r| r.text.contains("Add(")).expect("the call to Add");

    // 1. Over: one row at a time, the call included -- it runs, and the step lands on the
    //    instruction after it, in the same frame.
    for row in &rows[1..=call + 1] {
        let frames = step(&engine, &events, StepKind::Over, tid);
        assert_eq!((frames[0].name.as_str(), frames[0].instruction_pointer), ("Disasm.Program.Main()", Some(row.address)), "{row:?}");
    }

    // 2. Into, at the call on the next pass: the callee's first instruction.
    engine.request(Request::Continue).unwrap();
    let _ = wait_stopped(&events, WAIT);
    for _ in 0..call {
        step(&engine, &events, StepKind::Over, tid);
    }
    // Measured (linux-x64): the step stops in the prolog, before any line -- the
    // instruction the call jumped to, `push rbp` -- with the caller's IP the return address.
    let frames = step(&engine, &events, StepKind::Into, tid);
    let at = frames[0].instruction_pointer.unwrap();
    assert_eq!(frames[0].name, "Disasm.Program.Add(int a, int b)");
    assert_eq!(frames[1].instruction_pointer, Some(rows[call + 1].address), "the caller's IP is the return address");
    let add = disassemble(&engine, at, 0, -400, 401);
    let entry = add.iter().find(|r| r.symbol.as_deref() == Some("Disasm.Program.Add(int a, int b)")).expect("Add's code");
    assert_eq!(entry.address, at, "the callee's first instruction: {entry:?}");
    assert_eq!(add[400].line, 0, "the prolog has no line");
    if cfg!(target_arch = "x86_64") {
        assert_eq!(entry.text, "push rbp");
    }

    // 3. Out: back at the return address, mid-line, before the result is stored.
    let frames = step(&engine, &events, StepKind::Out, tid);
    assert_eq!((frames[0].name.as_str(), frames[0].instruction_pointer), ("Disasm.Program.Main()", Some(rows[call + 1].address)));
    let _ = engine.request(Request::Disconnect { terminate: true });
}
