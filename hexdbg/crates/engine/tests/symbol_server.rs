//! A symbol server, live and offline: a module with no PDB beside it gets its portable PDB
//! from the configured search paths -- a symbol server by its SSQP key, or a directory --
//! checked against the assembly's CodeView id and cached; only with just-my-code off, and
//! the symbols leave it someone else's code.
//!
//! The program is `difftest/corpus/SourceLinked` copied without its PDB (its CodeView path is
//! `/_/SourceLinked/obj/...`, which exists nowhere, so nothing finds it by that either); the
//! server is this test, on a loopback port of its own choosing, so nothing needs the
//! internet. The Microsoft server itself was verified by hand (ROADMAP §4D).

mod common;

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use common::{built, marker_line, repo_root, wait_exit};
use engine::{DebugEvent, Engine, LaunchConfig, LineBreakpoint, ModuleSummary, Reply, Request, StackFrame, SymbolSettings};

/// One debuggee at a time (`gates.rs` says why).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A symbol server that has one file, `pdb`, at `/symbols/<key>`, and answers 404 to the
/// rest. Every path asked for is recorded.
struct Server {
    port: u16,
    asked: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    fn start(key: String, pdb: Vec<u8>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (seen, done) = (asked.clone(), stop.clone());
        let thread = std::thread::spawn(move || {
            while !done.load(Ordering::SeqCst) {
                let Ok((stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                };
                stream.set_nonblocking(false).unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                if reader.read_line(&mut first).is_err() {
                    continue;
                }
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" {
                        break;
                    }
                }
                let path = first.split_whitespace().nth(1).unwrap_or("").to_string();
                seen.lock().unwrap().push(path.clone());
                let mut out = stream;
                let _ = if path == format!("/symbols/{key}") {
                    let _ = write!(out, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", pdb.len());
                    out.write_all(&pdb)
                } else {
                    write!(out, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                };
            }
        });
        Server { port, asked, stop, thread: Some(thread) }
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}/symbols", self.port)
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("hexdbg-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// SourceLinked's build, copied without its PDB. Returns the dll and the PDB's bytes.
fn without_symbols(into: &Path) -> (PathBuf, Vec<u8>) {
    let dll = built("SourceLinked");
    let dir = dll.parent().unwrap();
    for file in ["SourceLinked.dll", "SourceLinked.runtimeconfig.json", "SourceLinked.deps.json"] {
        std::fs::copy(dir.join(file), into.join(file)).unwrap();
    }
    (into.join("SourceLinked.dll"), std::fs::read(dir.join("SourceLinked.pdb")).unwrap())
}

/// The key the program's PDB is stored under, from its CodeView entry.
fn key_of(dll: &Path) -> String {
    let image = std::fs::read(dll).unwrap();
    let cv = ppdb::pe::PeFile::parse(&image).unwrap().codeview().unwrap();
    assert!(cv.portable, "the corpus PDBs are portable");
    engine::symbols::portable_pdb_key("SourceLinked.pdb", &cv.guid)
}

fn launch(dll: &Path, settings: serde_json::Value, just_my_code: bool) -> (Engine, Receiver<DebugEvent>) {
    let (engine, events) = Engine::start().expect("engine (needs dbgshim)");
    engine.request(Request::SymbolSettings(SymbolSettings::from_configuration(&settings).unwrap())).unwrap();
    engine
        .request(Request::Launch(LaunchConfig {
            program: dll.to_path_buf(),
            args: vec![],
            cwd: Some(dll.parent().unwrap().to_path_buf()),
            env: vec![],
            stop_at_entry: false,
            just_my_code,
            step_filtering: true,
            func_eval: Default::default(),
        }))
        .expect("launch");
    let line = marker_line(&repo_root().join("difftest/corpus/SourceLinked/Helper.cs"), "summed");
    let Reply::Breakpoints(s) = engine.request(Request::SetBreakpoints { path: "/_/SourceLinked/Helper.cs".into(), breakpoints: vec![LineBreakpoint { line, ..Default::default() }] }).unwrap() else { panic!() };
    assert_eq!(s.len(), 1);
    engine.request(Request::ConfigurationDone).unwrap();
    (engine, events)
}

/// Run to the first stop, keeping the debugger's log lines on the way.
fn run_to_stop(events: &Receiver<DebugEvent>) -> (u32, Vec<String>) {
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut logs = Vec::new();
    loop {
        match events.recv_timeout(deadline.checked_duration_since(Instant::now()).expect("timed out waiting for a stop")).unwrap() {
            DebugEvent::Stopped { thread_id, .. } => return (thread_id, logs),
            DebugEvent::Exited { code } => panic!("exited with {code} before stopping; logs {logs:?}"),
            DebugEvent::Log { text, .. } => logs.push(text),
            _ => {}
        }
    }
}

fn stack(engine: &Engine, thread_id: u32) -> Vec<StackFrame> {
    let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 0 }).unwrap() else { panic!() };
    frames
}

fn program_module(engine: &Engine) -> ModuleSummary {
    let Reply::Modules { modules, .. } = engine.request(Request::Modules { start: 0, count: 0 }).unwrap() else { panic!() };
    modules.into_iter().find(|m| m.name == "SourceLinked.dll").expect("the program is listed")
}

fn finish(engine: &Engine, events: &Receiver<DebugEvent>) -> Vec<DebugEvent> {
    engine.request(Request::Continue).unwrap();
    run_to_exit(events)
}

/// The program runs to its end with no stop.
fn run_to_exit(events: &Receiver<DebugEvent>) -> Vec<DebugEvent> {
    let (code, seen) = wait_exit(events, Duration::from_secs(60));
    assert_eq!(code, 0);
    seen
}

#[test]
fn a_module_without_symbols_gets_them_from_a_symbol_server_and_the_cache() {
    let _one = serial();
    let dir = scratch("symsrv");
    let cache = scratch("symsrv-cache");
    let (dll, pdb) = without_symbols(&dir);
    let key = key_of(&dll);
    let server = Server::start(key.clone(), pdb.clone());
    let settings = serde_json::json!({ "symbolOptions": { "searchPaths": [server.url()], "cachePath": cache.to_string_lossy() } });

    let (engine, events) = launch(&dll, settings.clone(), false);
    let (thread, logs) = run_to_stop(&events);
    // Every module without symbols beside it was looked for; the program's was found.
    assert!(server.asked().contains(&format!("/symbols/{key}")), "{:?}", server.asked());
    assert!(server.asked().iter().any(|p| p.contains("system.private.corelib.pdb/")), "{:?}", server.asked());
    let cached = cache.join("symbols").join(&key);
    assert!(cached.is_file(), "not cached at {}", cached.display());
    assert_eq!(std::fs::read(&cached).unwrap(), pdb);
    assert!(logs.iter().any(|l| l.contains("loaded symbols for SourceLinked.dll from")), "{logs:?}");
    // The breakpoint set by the PDB's document bound in it, and the frames have lines.
    let frames = stack(&engine, thread);
    assert_eq!(frames[0].source.as_deref(), Some("/_/SourceLinked/Helper.cs"));
    assert_eq!(frames[0].line, marker_line(&repo_root().join("difftest/corpus/SourceLinked/Helper.cs"), "summed"));
    assert_eq!(frames[1].source.as_deref(), Some("/_/SourceLinked/Program.cs"));
    // Symbols, from the cache file, and still not the user's code.
    let m = program_module(&engine);
    assert!(m.symbols && !m.user_code, "{m:?}");
    assert_eq!(m.symbol_file.as_deref().map(Path::new), Some(cached.as_path()));
    finish(&engine, &events);

    // The next session reads the cache and asks the server for nothing it already has.
    let before = server.asked().iter().filter(|p| p.ends_with("/sourcelinked.pdb")).count();
    let (engine, events) = launch(&dll, settings, false);
    let (thread, _) = run_to_stop(&events);
    assert_eq!(stack(&engine, thread)[0].source.as_deref(), Some("/_/SourceLinked/Helper.cs"));
    assert_eq!(server.asked().iter().filter(|p| p.ends_with("/sourcelinked.pdb")).count(), before, "{:?}", server.asked());
    finish(&engine, &events);
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&cache);
}

#[test]
fn a_directory_search_path_and_a_wrong_pdb_and_just_my_code() {
    let _one = serial();
    let dir = scratch("symdir");
    let cache = scratch("symdir-cache");
    let (dll, pdb) = without_symbols(&dir);
    let symbols = scratch("symdir-pdbs");
    std::fs::write(symbols.join("SourceLinked.pdb"), &pdb).unwrap();

    // A directory: the PDB by name, read where it is.
    let settings = serde_json::json!({ "symbolOptions": { "searchPaths": [symbols.to_string_lossy()], "cachePath": cache.to_string_lossy() } });
    let (engine, events) = launch(&dll, settings, false);
    let (thread, _) = run_to_stop(&events);
    assert_eq!(stack(&engine, thread)[0].source.as_deref(), Some("/_/SourceLinked/Helper.cs"));
    let m = program_module(&engine);
    assert!(m.symbols && !m.user_code && m.symbol_file.as_deref().map(Path::new) == Some(symbols.join("SourceLinked.pdb").as_path()), "{m:?}");
    finish(&engine, &events);

    // A server that answers another build's PDB under the key: refused by its id, said so,
    // not cached; the program runs without symbols, so the breakpoint never binds.
    let other = std::fs::read(built("Embedded").with_extension("pdb")).unwrap();
    let server = Server::start(key_of(&dll), other);
    let settings = serde_json::json!({ "symbolOptions": { "searchPaths": [server.url()], "cachePath": cache.to_string_lossy() } });
    let (_engine, events) = launch(&dll, settings.clone(), false);
    let seen = run_to_exit(&events);
    let logs: Vec<String> = seen.iter().filter_map(|e| if let DebugEvent::Log { text, .. } = e { Some(text.clone()) } else { None }).collect();
    assert!(logs.iter().any(|l| l.contains("symbols for SourceLinked.dll") && l.contains("is not the PDB of")), "{logs:?}");
    assert!(!cache.join("symbols").join(key_of(&dll)).exists());

    // Just-my-code on: nothing is looked for at all.
    let asked = server.asked().len();
    let (_engine, events) = launch(&dll, settings, true);
    run_to_exit(&events);
    assert_eq!(server.asked().len(), asked, "{:?}", server.asked());
    for d in [dir, cache, symbols] {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[test]
fn suppress_jit_optimizations_is_what_lets_a_step_stop_in_a_module_with_found_symbols() {
    let _one = serial();
    let dir = scratch("symstep");
    let (dll, pdb) = without_symbols(&dir);
    let symbols = scratch("symstep-pdbs");
    std::fs::write(symbols.join("SourceLinked.pdb"), &pdb).unwrap();
    let program = repo_root().join("difftest/corpus/SourceLinked/Program.cs");
    for suppress in [true, false] {
        let settings = serde_json::json!({ "symbolOptions": { "searchPaths": [symbols.to_string_lossy()] }, "suppressJITOptimizations": suppress });
        let (engine, events) = launch(&dll, settings, false);
        let (thread, _) = run_to_stop(&events);
        engine.request(Request::Step { kind: engine::StepKind::Over, thread_id: thread }).unwrap();
        if suppress {
            // Compiled for debugging and JMC: the step from `return sum;` stops on the
            // method's closing brace, and the next one back in Main.
            let (thread, _) = run_to_stop(&events);
            let top = &stack(&engine, thread)[0];
            assert_eq!(top.source.as_deref(), Some("/_/SourceLinked/Helper.cs"), "{top:?}");
            assert_eq!(top.line, marker_line(&repo_root().join("difftest/corpus/SourceLinked/Helper.cs"), "summed") + 1, "{top:?}");
            engine.request(Request::Step { kind: engine::StepKind::Over, thread_id: thread }).unwrap();
            let (thread, _) = run_to_stop(&events);
            let top = &stack(&engine, thread)[0];
            assert_eq!(top.source.as_deref(), Some("/_/SourceLinked/Program.cs"), "{top:?}");
            assert_eq!(top.line, marker_line(&program, "printed") - 1, "{top:?}");
            finish(&engine, &events);
        } else {
            // As shipped: the runtime refuses it JMC status, and the (always JMC) stepper
            // goes through it to the end -- lines and sources, no stepping.
            run_to_exit(&events);
        }
    }
    for d in [dir, symbols] {
        let _ = std::fs::remove_dir_all(d);
    }
}
