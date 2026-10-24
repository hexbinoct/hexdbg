//! The module list, the loaded sources and the `source` request, live: what each loaded
//! module says (symbols, the PDB they came from, whether the JIT optimizes it), the same
//! modules in the `Module` events and the `Modules` reply, paging, one source per document
//! of the symbols, and a document's text served from its PDB when the path it was built
//! under exists nowhere -- `difftest/corpus/Embedded`, built with every source embedded and
//! its directory mapped to `/_/Embedded`.

mod common;

use std::collections::HashSet;
use std::path::Path;
use std::sync::mpsc::Receiver;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use common::{built, marker_line, repo_root, wait_exit};
use engine::{DebugEvent, Engine, LaunchConfig, LineBreakpoint, ModuleSummary, Reply, Request, SourceSummary, StackFrame};

/// One debuggee at a time (`gates.rs` says why).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn launch(project: &str) -> (Engine, Receiver<DebugEvent>, std::path::PathBuf) {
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
            func_eval: Default::default(),
        }))
        .expect("launch");
    (engine, events, dll)
}

fn set(engine: &Engine, path: &str, line: u32) {
    let Reply::Breakpoints(s) = engine.request(Request::SetBreakpoints { path: path.into(), breakpoints: vec![LineBreakpoint { line, ..Default::default() }] }).unwrap() else { panic!() };
    assert_eq!(s.len(), 1);
}

/// Run to the first stop, keeping every event on the way.
fn run_to_stop(engine: &Engine, events: &Receiver<DebugEvent>) -> (u32, Vec<DebugEvent>) {
    engine.request(Request::ConfigurationDone).unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut seen = Vec::new();
    loop {
        let left = deadline.checked_duration_since(Instant::now()).expect("timed out waiting for a stop");
        match events.recv_timeout(left).expect("engine event") {
            DebugEvent::Stopped { thread_id, .. } => return (thread_id, seen),
            DebugEvent::Exited { code } => panic!("exited with {code} before stopping"),
            other => seen.push(other),
        }
    }
}

fn modules(engine: &Engine, start: usize, count: usize) -> (Vec<ModuleSummary>, usize) {
    match engine.request(Request::Modules { start, count }).unwrap() {
        Reply::Modules { modules, total } => (modules, total),
        other => panic!("{other:?}"),
    }
}

fn loaded_sources(engine: &Engine) -> Vec<SourceSummary> {
    match engine.request(Request::LoadedSources).unwrap() {
        Reply::Sources(s) => s,
        other => panic!("{other:?}"),
    }
}

fn source(engine: &Engine, reference: u32, path: Option<&str>) -> engine::Result<String> {
    engine.request(Request::Source { reference, path: path.map(str::to_string) }).map(|r| match r {
        Reply::Source(text) => text,
        other => panic!("{other:?}"),
    })
}

fn stack(engine: &Engine, thread_id: u32) -> Vec<StackFrame> {
    let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 0 }).unwrap() else { panic!() };
    frames
}

fn finish(engine: &Engine, events: &Receiver<DebugEvent>) {
    engine.request(Request::Continue).unwrap();
    let (code, _) = wait_exit(events, Duration::from_secs(60));
    assert_eq!(code, 0);
}

fn same_file(a: &str, b: &Path) -> bool {
    ppdb::same_document(a, &b.to_string_lossy())
}

#[test]
fn the_module_list_says_what_each_module_has_and_pages() {
    let _one = serial();
    let (engine, events, dll) = launch("Basics");
    // Asked before the program runs: nothing has loaded, and that is an answer.
    assert_eq!(modules(&engine, 0, 0), (vec![], 0));
    assert!(loaded_sources(&engine).is_empty());
    let program = repo_root().join("difftest/corpus/Basics/Program.cs");
    set(&engine, &program.to_string_lossy(), marker_line(&program, "probe"));
    let (thread, seen) = run_to_stop(&engine, &events);

    let (all, total) = modules(&engine, 0, 0);
    assert_eq!(total, all.len());
    assert!(total >= 3, "{all:?}");
    let ids: HashSet<usize> = all.iter().map(|m| m.id).collect();
    assert_eq!(ids.len(), all.len(), "ids are unique");

    // The program: symbols from the PDB beside it, user code, and not optimized -- the
    // debugger turns optimization off for every module it has symbols for.
    let basics = all.iter().find(|m| m.name == "Basics.dll").expect("Basics.dll is listed");
    assert!(same_file(basics.path.as_deref().unwrap(), &dll));
    assert!(basics.symbols && basics.user_code);
    assert!(same_file(basics.symbol_file.as_deref().unwrap(), &dll.with_extension("pdb")));
    assert_eq!(basics.optimized, Some(false));
    assert!(basics.base != 0 && basics.size > 0);
    // CoreLib: no symbols, not user code, and optimized as it ships.
    let corelib = all.iter().find(|m| m.name == "System.Private.CoreLib.dll").expect("CoreLib is listed");
    assert!(!corelib.symbols && !corelib.user_code && corelib.symbol_file.is_none());
    assert_eq!(corelib.optimized, Some(true));
    assert!(corelib.path.as_deref().is_some_and(|p| Path::new(p).is_file()));

    // A page is a window on the same list, with the same total.
    assert_eq!(modules(&engine, 1, 2), (all[1..3].to_vec(), total));
    assert_eq!(modules(&engine, total - 1, 5), (all[total - 1..].to_vec(), total));
    assert_eq!(modules(&engine, total + 3, 0), (vec![], total));

    // Each module was announced as it loaded, as the list describes it now.
    let announced: Vec<&ModuleSummary> = seen.iter().filter_map(|e| if let DebugEvent::Module(m) = e { Some(m) } else { None }).collect();
    assert_eq!(announced.len(), all.len());
    for m in &all {
        assert!(announced.contains(&m), "{m:?} was not announced as it is listed");
    }

    // The loaded sources: the documents of Basics' PDB, each once, each a file on this
    // machine, so none carries a reference; and each announced once as it loaded.
    let sources = loaded_sources(&engine);
    assert!(sources.iter().any(|s| same_file(&s.path, &program)), "{sources:?}");
    assert_eq!(sources.iter().map(|s| s.path.as_str()).collect::<HashSet<_>>().len(), sources.len());
    assert!(sources.iter().all(|s| s.reference.is_none() && Path::new(&s.path).is_file()), "{sources:?}");
    let announced: Vec<&SourceSummary> = seen.iter().filter_map(|e| if let DebugEvent::LoadedSource(s) = e { Some(s) } else { None }).collect();
    assert_eq!(announced.len(), sources.len());
    assert!(sources.iter().all(|s| announced.contains(&s)));
    // A source on disk is the client's to read; the debugger serves only embedded text.
    let refused = source(&engine, 0, Some(&program.to_string_lossy())).unwrap_err().to_string();
    assert!(refused.contains("not a source embedded"), "{refused}");
    assert!(source(&engine, 7, None).unwrap_err().to_string().contains("no source has sourceReference 7"));
    // Every frame of the stop is in a file, so none carries a reference either.
    assert!(stack(&engine, thread).iter().all(|f| f.source_reference.is_none()));

    finish(&engine, &events);
}

#[test]
fn a_source_embedded_in_the_pdb_is_served_by_its_reference() {
    let _one = serial();
    let (engine, events, dll) = launch("Embedded");
    let dir = repo_root().join("difftest/corpus/Embedded");
    let helper = dir.join("Helper.cs");
    // The breakpoint is set by the path the PDB knows, the one a client has from a frame.
    set(&engine, "/_/Embedded/Helper.cs", marker_line(&helper, "summed"));
    let (thread, seen) = run_to_stop(&engine, &events);

    let frames = stack(&engine, thread);
    assert_eq!(frames[0].source.as_deref(), Some("/_/Embedded/Helper.cs"));
    assert_eq!(frames[1].source.as_deref(), Some("/_/Embedded/Program.cs"));
    let (Some(in_helper), Some(in_program)) = (frames[0].source_reference, frames[1].source_reference) else {
        panic!("a frame in an embedded document with no file carries a reference: {frames:?}")
    };
    assert_ne!(in_helper, in_program);
    let on_disk = |file: &str| std::fs::read_to_string(dir.join(file)).unwrap().trim_start_matches('\u{feff}').to_string();
    assert_eq!(source(&engine, in_helper, None).unwrap(), on_disk("Helper.cs"));
    // By reference, whatever the path says; by path when there is no reference.
    assert_eq!(source(&engine, in_program, Some("/_/Embedded/Helper.cs")).unwrap(), on_disk("Program.cs"));
    assert_eq!(source(&engine, 0, Some("/_/Embedded/Program.cs")).unwrap(), on_disk("Program.cs"));

    // The loaded sources carry the same references, and so did their events.
    let sources = loaded_sources(&engine);
    let reference_of = |path: &str| sources.iter().find(|s| s.path == path).unwrap_or_else(|| panic!("{path} in {sources:?}")).reference;
    assert_eq!(reference_of("/_/Embedded/Helper.cs"), Some(in_helper));
    assert_eq!(reference_of("/_/Embedded/Program.cs"), Some(in_program));
    assert!(sources.iter().all(|s| s.reference.is_some()), "every document of this build is embedded and none is on disk: {sources:?}");
    assert!(seen.iter().any(|e| matches!(e, DebugEvent::LoadedSource(s) if s.path == "/_/Embedded/Helper.cs" && s.reference == Some(in_helper))));

    let (all, _) = modules(&engine, 0, 0);
    let module = all.iter().find(|m| m.name == "Embedded.dll").unwrap();
    assert!(same_file(module.symbol_file.as_deref().unwrap(), &dll.with_extension("pdb")));

    finish(&engine, &events);
}
