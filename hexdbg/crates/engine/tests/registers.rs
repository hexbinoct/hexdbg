//! A frame's registers (`registers.rs`, `showRegisters`), on `difftest/corpus/Disasm` stopped
//! in `Add` with `Main` its caller. Neither oracle has a registers scope (netcoredbg's and
//! sharpdbg's `scopes` answer locals only), so this file and the DAP test in
//! `crates/hexdbg/tests/preferences.rs` are the evidence. What is checked against an
//! independent truth: the leaf's program counter is the frame's own instruction pointer and
//! lies inside the method's code as `disassemble` decodes it; the caller's is its return
//! address; and on arm64 the caller's fp and pc are the frame record the leaf's fp points
//! at, read through `readMemory`.
//!
//! Needs `dotnet` and dbgshim (NuGet `Microsoft.Diagnostics.DbgShim.<rid>`); fails rather
//! than skips without them.

mod common;

use std::sync::Mutex;
use std::time::Duration;

use common::{built, marker_line, repo_root, variables, wait_stopped};
use engine::{Engine, LaunchConfig, LineBreakpoint, Preferences, Reply, Request, Scope, StackFrame, StopReason, Variable};

const WAIT: Duration = Duration::from_secs(60);

/// One debuggee at a time (`gates.rs`, 2026-09-25).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn scopes(engine: &Engine, frame_id: u32) -> Vec<Scope> {
    let Reply::Scopes(scopes) = engine.request(Request::Scopes { frame_id }).unwrap() else { panic!() };
    scopes
}

fn value(rows: &[Variable], name: &str) -> u64 {
    let row = rows.iter().find(|v| v.name == name).unwrap_or_else(|| panic!("no '{name}' in {rows:#?}"));
    u64::from_str_radix(row.value.strip_prefix("0x").expect("hex"), 16).unwrap()
}

fn names(rows: &[Variable]) -> Vec<&str> {
    rows.iter().map(|v| v.name.as_str()).collect()
}

fn word(bytes: &[u8]) -> u64 {
    u64::from_le_bytes(bytes.try_into().unwrap())
}

#[test]
fn a_frames_registers_are_its_own_and_a_callers_are_only_what_an_unwind_restores() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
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
    let line = marker_line(&source, "add");
    let Reply::Breakpoints(statuses) = engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![LineBreakpoint { line, ..Default::default() }] }).unwrap() else { panic!() };
    engine.request(Request::ConfigurationDone).unwrap();
    let (reason, tid) = wait_stopped(&events, WAIT);
    assert_eq!(reason, StopReason::Breakpoint(vec![statuses[0].id]));
    let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id: tid, start: 0, levels: 0 }).unwrap() else { panic!() };
    let frames: Vec<StackFrame> = frames;
    assert_eq!((frames[0].name.as_str(), frames[1].name.as_str()), ("Disasm.Program.Add(int a, int b)", "Disasm.Program.Main()"));

    // 1. Not asked for: the scopes are exactly what they were, `Locals` alone.
    let plain = scopes(&engine, frames[0].id);
    assert_eq!(plain.iter().map(|s| (s.name.as_str(), s.presentation_hint, s.partial)).collect::<Vec<_>>(), [("Locals", None, false)]);

    engine.request(Request::Preferences(Preferences { show_registers: true, ..Default::default() })).unwrap();

    // 2. The leaf: every general register, its pc the frame's IP, inside `Add`'s code.
    let leaf_scopes = scopes(&engine, frames[0].id);
    assert_eq!(leaf_scopes.len(), 2, "{leaf_scopes:?}");
    assert_eq!(leaf_scopes[0].name, "Locals", "Locals stays first");
    let leaf_scope = &leaf_scopes[1];
    assert_eq!((leaf_scope.name.as_str(), leaf_scope.presentation_hint, leaf_scope.partial), ("Registers", Some("registers"), false));
    let leaf = variables(&engine, leaf_scope.reference);
    eprintln!("leaf: {:?}", leaf.iter().map(|v| format!("{}={}", v.name, v.value)).collect::<Vec<_>>());
    assert_eq!(leaf.len() as u32, leaf_scope.named, "namedVariables counts the rows");
    let (pc_name, sp_name, fp_name) = if cfg!(target_arch = "x86_64") { ("rip", "rsp", "rbp") } else { ("pc", "sp", "fp") };
    assert_eq!(&names(&leaf)[..3], [pc_name, sp_name, fp_name]);
    let general = if cfg!(target_arch = "x86_64") { 17 } else { 33 };
    assert_eq!(leaf.iter().filter(|v| v.type_name == "64-bit").count(), general, "every general register: {:?}", names(&leaf));
    let pc = value(&leaf, pc_name);
    assert_eq!(Some(pc), frames[0].instruction_pointer, "the leaf's pc is the frame's instruction pointer");
    let Reply::Disassembly(rows) = engine.request(Request::Disassemble { address: pc, offset: 0, instruction_offset: -64, count: 128 }).unwrap() else { panic!() };
    let add: Vec<_> = rows.iter().filter(|r| !r.invalid && r.symbol.as_deref() == Some("Disasm.Program.Add(int a, int b)")).collect();
    let (start, end) = (add.first().unwrap().address, add.last().map(|r| r.address + r.bytes.len() as u64).unwrap());
    assert!((start..end).contains(&pc), "pc 0x{pc:x} inside Add's code [0x{start:x}, 0x{end:x})");
    let sp = value(&leaf, sp_name);
    assert!(sp != 0 && sp % 16 == 0, "sp 0x{sp:x} is non-zero and 16-aligned at the stop");
    let fp = value(&leaf, fp_name);
    assert!(fp >= sp, "the frame pointer is at or above the stack pointer: fp 0x{fp:x}, sp 0x{sp:x}");
    // An address is offered where memory reads there: the pointers always.
    for name in [pc_name, sp_name, fp_name] {
        assert_eq!(leaf.iter().find(|v| v.name == name).unwrap().memory_reference, Some(value(&leaf, name)), "{name}");
    }
    // The flags, and their bits.
    let flags_name = if cfg!(target_arch = "x86_64") { "eflags" } else { "cpsr" };
    let flags = leaf.iter().find(|v| v.name == flags_name).unwrap_or_else(|| panic!("the leaf has {flags_name}: {:?}", names(&leaf)));
    let bits = variables(&engine, flags.reference);
    let expected: &[&str] = if cfg!(target_arch = "x86_64") { &["CF", "PF", "AF", "ZF", "SF", "TF", "IF", "DF", "OF"] } else { &["N", "Z", "C", "V"] };
    assert_eq!(names(&bits), expected);
    let flag_value = u32::from_str_radix(flags.value.strip_prefix("0x").unwrap(), 16).unwrap();
    for (row, bit) in bits.iter().zip(if cfg!(target_arch = "x86_64") { vec![0, 2, 4, 6, 7, 8, 9, 10, 11] } else { vec![31, 30, 29, 28] }) {
        assert_eq!(row.value, ((flag_value >> bit) & 1).to_string(), "{row:?}");
    }
    // The vector registers, where the leaf context carries them.
    if let Some(vectors) = leaf.iter().find(|v| v.name == "Vector registers") {
        let rows = variables(&engine, vectors.reference);
        assert_eq!(rows.len(), if cfg!(target_arch = "x86_64") { 16 } else { 32 });
        assert!(rows.iter().all(|r| r.value.len() == 34 && r.type_name == "128-bit"), "{rows:?}");
        eprintln!("vectors: {:?}", rows.iter().take(4).map(|v| format!("{}={}", v.name, v.value)).collect::<Vec<_>>());
    } else {
        eprintln!("the leaf context carries no floating-point state");
    }

    // 3. The caller: partial, only what an unwind restores, its pc the return address.
    let caller_scopes = scopes(&engine, frames[1].id);
    let caller_scope = &caller_scopes[1];
    assert_eq!((caller_scope.name.as_str(), caller_scope.presentation_hint, caller_scope.partial), ("Registers (partial)", Some("registers"), true));
    let caller = variables(&engine, caller_scope.reference);
    eprintln!("caller: {:?}", caller.iter().map(|v| format!("{}={}", v.name, v.value)).collect::<Vec<_>>());
    let preserved: Vec<String> = if cfg!(target_arch = "x86_64") {
        let mut n = vec!["rip", "rsp", "rbp", "rbx"];
        if cfg!(windows) {
            n.extend(["rsi", "rdi"]);
        }
        n.extend(["r12", "r13", "r14", "r15"]);
        n.into_iter().map(String::from).collect()
    } else {
        ["pc", "sp", "fp"].into_iter().map(String::from).chain((19..=28).map(|n| format!("x{n}"))).collect()
    };
    assert_eq!(names(&caller), preserved.iter().map(String::as_str).collect::<Vec<_>>(), "no volatile register, no flags, no vectors");
    let caller_pc = value(&caller, pc_name);
    assert_eq!(Some(caller_pc), frames[1].instruction_pointer, "the caller's pc is its return address");
    let caller_sp = value(&caller, sp_name);
    assert!(caller_sp > sp && caller_sp % 16 == 0, "the caller's sp 0x{caller_sp:x} is above the leaf's 0x{sp:x} and aligned");
    if cfg!(target_arch = "aarch64") {
        // The leaf's frame record: [fp] is the caller's fp, [fp + 8] the return address.
        let Reply::Memory(record) = engine.request(Request::ReadMemory { address: fp, offset: 0, count: 16 }).unwrap() else { panic!() };
        assert_eq!(record.data.len(), 16);
        assert_eq!(value(&caller, "fp"), word(&record.data[..8]), "the caller's fp is the one the leaf saved");
        assert_eq!(caller_pc, word(&record.data[8..]), "the caller's pc is the lr the leaf saved");
    }

    // 4. Read-only in this cut.
    let refused = engine.request(Request::SetVariable { reference: leaf_scope.reference, name: sp_name.into(), value: "0".into() }).unwrap_err();
    assert_eq!(refused.to_string(), format!("'{sp_name}' is a register, and this version of hexdbg does not set registers"));
    assert_eq!(value(&variables(&engine, leaf_scope.reference), sp_name), sp, "and nothing was written");

    // 5. Stop-scoped: after a resume the old reference is stale, and the next stop's leaf is
    //    read fresh (the second call to `Add`, from the loop).
    engine.request(Request::Continue).unwrap();
    let (reason, tid) = wait_stopped(&events, WAIT);
    assert_eq!(reason, StopReason::Breakpoint(vec![statuses[0].id]));
    let stale = engine.request(Request::Variables { reference: leaf_scope.reference, start: 0, count: None }).unwrap_err();
    assert!(stale.to_string().contains("stale"), "{stale}");
    let Reply::StackTrace { frames: again, .. } = engine.request(Request::StackTrace { thread_id: tid, start: 0, levels: 2 }).unwrap() else { panic!() };
    let fresh = variables(&engine, scopes(&engine, again[0].id)[1].reference);
    assert_eq!(Some(value(&fresh, pc_name)), again[0].instruction_pointer);
    assert_ne!(again[1].instruction_pointer, frames[1].instruction_pointer, "called from the loop this time, another return address");
    let _ = engine.request(Request::Disconnect { terminate: true });
}
