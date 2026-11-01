//! SourceLink, live: a document whose path exists nowhere and whose text is not embedded is
//! served through its PDB's SourceLink map when the configuration allows the URL -- fetched
//! at the `source` request and never before, cached on disk, checked against the checksum
//! the PDB recorded, and refused with what went wrong otherwise.
//!
//! `difftest/corpus/SourceLinked` maps its build directory to `/_/SourceLinked` and links
//! `/_/SourceLinked/*` to `http://127.0.0.1:28461/hexdbg/SourceLinked/*`; this test is the
//! server on that port, so nothing here needs the internet. The port is fixed because the
//! URL is compiled into the PDB.

mod common;

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use common::{built, marker_line, repo_root, wait_exit, wait_stopped};
use engine::{DebugEvent, Engine, LaunchConfig, LineBreakpoint, Reply, Request, SourceSummary, StackFrame, SymbolSettings};

const PORT: u16 = 28461;

/// One server on the port at a time: the corpus PDB names `127.0.0.1:28461`, so two tests
/// cannot each bind it. (It was also "one debuggee at a time" for two ICorDebug sessions
/// colliding; that cause is gone (`gates.rs`, 2026-10-31), but this one is not, so the lock
/// stays. Not measured unserialised: the second bind would fail by construction.)
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn corpus() -> PathBuf {
    repo_root().join("difftest/corpus/SourceLinked")
}

/// The SourceLink host: `Program.cs` as it is on disk, `Helper.cs` edited (another revision
/// of the file, which the checksum must catch), anything else -- `Unpublished.cs` -- 404. Every path asked for is
/// recorded.
struct Server {
    asked: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", PORT)).unwrap_or_else(|e| panic!("the SourceLink test server needs 127.0.0.1:{PORT}, which the corpus PDB names: {e}"));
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
                let body = match path.as_str() {
                    "/hexdbg/SourceLinked/Program.cs" => Some(std::fs::read(corpus().join("Program.cs")).unwrap()),
                    "/hexdbg/SourceLinked/Helper.cs" => Some(std::fs::read_to_string(corpus().join("Helper.cs")).unwrap().replace("sum += i;", "sum += i * 2;").into_bytes()),
                    _ => None,
                };
                let mut out = stream;
                let _ = match body {
                    Some(b) => {
                        let _ = write!(out, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\n", b.len());
                        out.write_all(&b)
                    }
                    None => write!(out, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
                };
            }
        });
        Server { asked, stop, thread: Some(thread) }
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

fn launch(settings: SymbolSettings) -> (Engine, Receiver<DebugEvent>) {
    let dll = built("SourceLinked");
    let (engine, events) = Engine::start().expect("engine (needs dbgshim)");
    engine.request(Request::SymbolSettings(settings)).unwrap();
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
    let line = marker_line(&corpus().join("Helper.cs"), "summed");
    let Reply::Breakpoints(s) = engine.request(Request::SetBreakpoints { path: "/_/SourceLinked/Helper.cs".into(), breakpoints: vec![LineBreakpoint { line, ..Default::default() }] }).unwrap() else { panic!() };
    assert_eq!(s.len(), 1);
    engine.request(Request::ConfigurationDone).unwrap();
    (engine, events)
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

fn loaded_sources(engine: &Engine) -> Vec<SourceSummary> {
    match engine.request(Request::LoadedSources).unwrap() {
        Reply::Sources(s) => s,
        other => panic!("{other:?}"),
    }
}

fn finish(engine: &Engine, events: &Receiver<DebugEvent>) {
    engine.request(Request::Continue).unwrap();
    let (code, _) = wait_exit(events, Duration::from_secs(60));
    assert_eq!(code, 0);
}

fn on_disk(file: &str) -> String {
    std::fs::read_to_string(corpus().join(file)).unwrap().trim_start_matches('\u{feff}').to_string()
}

fn fresh_cache(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("hexdbg-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn allowing(pattern: &str, cache: &Path) -> SymbolSettings {
    SymbolSettings::from_configuration(&serde_json::json!({
        "sourceLinkOptions": { pattern: { "enabled": true }, "*": { "enabled": false } },
        "symbolOptions": { "cachePath": cache.to_string_lossy() },
    }))
    .unwrap()
}

#[test]
fn a_linked_source_is_fetched_at_the_source_request_cached_and_checked() {
    let _one = serial();
    let server = Server::start();
    let cache = fresh_cache("sourcelink");
    let (engine, events) = launch(allowing("http://127.0.0.1:28461/*", &cache));
    let (_, thread) = wait_stopped(&events, Duration::from_secs(60));

    // Frames in both documents carry a reference, and the module's load fetched nothing.
    let frames = stack(&engine, thread);
    assert_eq!(frames[0].source.as_deref(), Some("/_/SourceLinked/Helper.cs"));
    assert_eq!(frames[1].source.as_deref(), Some("/_/SourceLinked/Program.cs"));
    let (Some(in_helper), Some(in_program)) = (frames[0].source_reference, frames[1].source_reference) else {
        panic!("a frame in a linked document with no file carries a reference: {frames:?}")
    };
    assert_ne!(in_helper, in_program);
    assert!(server.asked().is_empty(), "fetched before anyone asked: {:?}", server.asked());
    // Every document of the build is linked and none is on disk (the SDK's generated ones
    // are embedded as well, and served from the PDB).
    let sources = loaded_sources(&engine);
    assert!(sources.iter().any(|s| s.path == "/_/SourceLinked/Program.cs" && s.reference == Some(in_program)), "{sources:?}");
    assert!(sources.iter().all(|s| s.reference.is_some()), "{sources:?}");

    // The source request fetches it, from the URL the map gives, and the text is the file.
    assert_eq!(source(&engine, in_program, None).unwrap(), on_disk("Program.cs"));
    assert_eq!(server.asked(), ["/hexdbg/SourceLinked/Program.cs"]);
    let cached = cache.join("sources/http/127.0.0.1_28461/hexdbg/SourceLinked/Program.cs");
    assert!(cached.is_file(), "not cached at {}", cached.display());
    // Asked again, by reference or by path, it comes from the cache.
    assert_eq!(source(&engine, in_program, None).unwrap(), on_disk("Program.cs"));
    assert_eq!(source(&engine, 0, Some("/_/SourceLinked/Program.cs")).unwrap(), on_disk("Program.cs"));
    assert_eq!(server.asked().len(), 1, "{:?}", server.asked());

    // The host answers another revision of Helper.cs: refused, by its checksum, and not
    // cached as if it were the file.
    let refused = source(&engine, in_helper, None).unwrap_err().to_string();
    assert!(refused.contains("is not the file SourceLinked.dll was built from") && refused.contains("SHA-256"), "{refused}");
    assert!(!cache.join("sources/http/127.0.0.1_28461/hexdbg/SourceLinked/Helper.cs").exists());
    // A document the host does not have: refused with what the host said.
    let unpublished = sources.iter().find(|s| s.path == "/_/SourceLinked/Unpublished.cs").expect("Unpublished.cs is a document");
    let refused = source(&engine, unpublished.reference.unwrap(), None).unwrap_err().to_string();
    assert!(refused.contains("could not be fetched through the SourceLink of SourceLinked.dll") && refused.contains("HTTP 404"), "{refused}");

    // With the server gone, the cached copy still serves.
    drop(server);
    assert_eq!(source(&engine, in_program, None).unwrap(), on_disk("Program.cs"));

    finish(&engine, &events);
    let _ = std::fs::remove_dir_all(&cache);
}

#[test]
fn a_linked_source_whose_url_no_rule_allows_is_not_served() {
    let _one = serial();
    let server = Server::start();
    let cache = fresh_cache("sourcelink-off");
    // Nothing configured: the default is to fetch nothing.
    let (engine, events) = launch(SymbolSettings::default());
    let (_, thread) = wait_stopped(&events, Duration::from_secs(60));
    let frames = stack(&engine, thread);
    assert_eq!(frames[0].source.as_deref(), Some("/_/SourceLinked/Helper.cs"));
    assert!(frames.iter().all(|f| f.source_reference.is_none()), "{frames:?}");
    // Only the SDK's generated files, which the PDB embeds, have one.
    assert!(loaded_sources(&engine).iter().all(|s| s.reference.is_none() || s.path.contains("/obj/")));
    let refused = source(&engine, 0, Some("/_/SourceLinked/Program.cs")).unwrap_err().to_string();
    assert!(refused.contains("sourceLinkOptions allows"), "{refused}");
    finish(&engine, &events);

    // A rule for another host does not reach this one.
    let (engine, events) = launch(allowing("https://raw.githubusercontent.com/*", &cache));
    let (_, thread) = wait_stopped(&events, Duration::from_secs(60));
    assert!(stack(&engine, thread).iter().all(|f| f.source_reference.is_none()));
    finish(&engine, &events);
    assert!(server.asked().is_empty(), "{:?}", server.asked());
}
