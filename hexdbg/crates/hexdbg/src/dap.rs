//! DAP over stdio. One thread reads requests and queues them, answering `cancel` itself;
//! one thread answers the queue in order through the engine; one thread turns engine events
//! into DAP events. A shared writer serialises them onto stdout, which is why the debuggee
//! never gets to write there (`engine::launch`).

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use engine::{BreakpointStatus, MemoryRead, DebugEvent, Engine, Error, EvalContext, ExceptionDetails, ExceptionFilter, FuncEvalOverrides, FunctionBreakpoint, LaunchConfig, LineBreakpoint, ModuleSummary, Reply, Request, StepKind, StopReason, SymbolSettings};
use serde_json::{json, Value};

use crate::srcmap::SourceMap;

/// DAP's `Module`. `symbolStatus` in netcoredbg's (and vsdbg's) words; `isOptimized` as
/// the runtime reported the module's JIT flags when it loaded; `path` only for a module
/// loaded from a file.
fn module_json(m: &ModuleSummary) -> Value {
    let mut out = json!({
        "id": m.id,
        "name": m.name,
        "isUserCode": m.user_code,
        "symbolStatus": if m.symbols { "Symbols loaded." } else { "Symbols not found." },
    });
    if let Some(path) = &m.path {
        out["path"] = json!(path);
    }
    if let Some(optimized) = m.optimized {
        out["isOptimized"] = json!(optimized);
    }
    if let Some(pdb) = &m.symbol_file {
        out["symbolFilePath"] = json!(pdb);
    }
    if m.size > 0 {
        out["addressRange"] = json!(format!("{}-{}", memory_reference_text(m.base), memory_reference_text(m.base + u64::from(m.size))));
    }
    out
}

/// `funcEval` and `funcEvalTimeoutMs` from a launch or attach configuration
/// (`engine::settings`). Only their JSON shape is checked here; the engine checks the
/// values, against the settings file, and refuses the launch with what was wrong.
fn func_eval_overrides(args: &Value) -> Result<FuncEvalOverrides, String> {
    let mode = match &args["funcEval"] {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        other => return Err(format!("funcEval {other} in the launch configuration is not a string; expected 'never', 'onRequest' or 'always'")),
    };
    let timeout_ms = match &args["funcEvalTimeoutMs"] {
        Value::Null => None,
        v => Some(v.as_u64().ok_or_else(|| format!("funcEvalTimeoutMs {v} in the launch configuration is not a whole number of milliseconds"))?),
    };
    Ok(FuncEvalOverrides { mode, timeout_ms })
}

/// A string field a client sends as `""` when it has nothing to say: read as absent.
fn non_empty(v: &Value) -> Option<String> {
    v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

/// DAP's `ExceptionDetails`: the message only when there is one, and the inner exception
/// as the one-element array the schema makes it; `stackTrace`: the `StackTrace` property
/// where the func-eval setting lets it be read (`always`), else the runtime's record of the
/// frames the exception was thrown through.
fn exception_details_json(details: &ExceptionDetails) -> Value {
    let mut body = json!({
        "fullTypeName": details.full_type_name,
        "typeName": details.type_name,
        "evaluateName": "$exception",
    });
    if let Some(message) = &details.message {
        body["message"] = json!(message);
    }
    if let Some(inner) = &details.inner {
        body["innerException"] = json!([exception_details_json(inner)]);
    }
    if let Some(trace) = &details.stack_trace {
        body["stackTrace"] = json!(trace);
    }
    body
}

struct Writer {
    out: Mutex<Box<dyn Write + Send>>,
    seq: AtomicI64,
    log: Option<Mutex<File>>,
    /// The requests a `cancel` reached before they were answered: each one's response goes
    /// out as DAP's `cancelled` failure, whatever the engine answered.
    cancelled: Mutex<HashSet<i64>>,
}

impl Writer {
    fn log(&self, direction: &str, msg: &Value) {
        if let Some(log) = &self.log {
            if let Ok(mut f) = log.lock() {
                let _ = writeln!(f, "{direction} {msg}");
            }
        }
    }

    fn send(&self, msg: Value) {
        let mut out = self.out.lock().unwrap();
        self.write_locked(&mut **out, msg);
    }

    /// One message onto the wire, with the lock already held. The seq is taken here, under
    /// the lock, so seq order is wire order: taken outside it, a response could carry a
    /// lower seq than the event that overtook it.
    fn write_locked(&self, out: &mut dyn Write, mut msg: Value) {
        if msg["type"] == "response" {
            if let Some(request_seq) = msg["request_seq"].as_i64() {
                if self.cancelled.lock().unwrap().remove(&request_seq) {
                    msg = json!({ "type": "response", "request_seq": request_seq, "command": msg["command"], "success": false, "message": engine::CANCELLED });
                }
            }
        }
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        msg["seq"] = json!(seq);
        self.log("->", &msg);
        let body = msg.to_string();
        let _ = write!(out, "Content-Length: {}\r\n\r\n{}", body.len(), body);
        let _ = out.flush();
    }

    fn event(&self, name: &str, body: Value) {
        self.send(json!({ "type": "event", "event": name, "body": body }));
    }

    fn response(request: &Value, body: Option<Value>) -> Value {
        let mut msg = json!({
            "type": "response",
            "request_seq": request["seq"],
            "command": request["command"],
            "success": true,
        });
        if let Some(b) = body {
            msg["body"] = b;
        }
        msg
    }

    fn failure(request: &Value, message: &str) -> Value {
        json!({
            "type": "response",
            "request_seq": request["seq"],
            "command": request["command"],
            "success": false,
            "message": message,
        })
    }

    fn respond(&self, request: &Value, body: Option<Value>) {
        self.send(Self::response(request, body));
    }

    fn fail(&self, request: &Value, message: &str) {
        self.send(Self::failure(request, message));
    }
}

fn read_message(input: &mut impl BufRead) -> Option<Value> {
    let mut length: Option<usize> = None;
    loop {
        let mut line = String::new();
        if input.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            if length.is_some() {
                break;
            }
            continue;
        }
        if let Some(v) = line.strip_prefix("Content-Length:") {
            length = v.trim().parse().ok();
        }
    }
    let mut body = vec![0u8; length?];
    input.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

/// This process's stdin and stdout, as handles of the protocol's own. A launch swaps the
/// standard handles for the debuggee's pipes while it creates the process
/// (`icordebug::proc::StdioSwap`), and the reader and the event thread do not stop for it: a
/// read through fd 0 inside that window reads the child's stdin pipe, and gets end of file
/// when the launch closes it (measured: vscode-smoke's `embedded` session, whose three
/// requests arrive together, lost its adapter that way). Duplicated before anything runs,
/// and not inheritable, so the debuggee never holds them either.
pub(crate) fn protocol_handles() -> std::io::Result<(File, File)> {
    #[cfg(unix)]
    {
        use std::os::fd::AsFd;
        Ok((File::from(std::io::stdin().as_fd().try_clone_to_owned()?), File::from(std::io::stdout().as_fd().try_clone_to_owned()?)))
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsHandle;
        Ok((File::from(std::io::stdin().as_handle().try_clone_to_owned()?), File::from(std::io::stdout().as_handle().try_clone_to_owned()?)))
    }
}

/// The key a hangup's `disconnect` carries (`hangup`): the request no client sent.
const HANGUP: &str = "hexdbg.hangup";

/// The `disconnect` a session is ended with when its client goes without sending one: its
/// input closed, or this process was asked to end by a signal. It takes DAP's default --
/// terminate what was launched, detach from what was attached -- through the same handler a
/// client's `disconnect` does, after every request already read; nothing answers it.
fn hangup(why: &str) -> Value {
    json!({ "type": "request", "seq": 0, "command": "disconnect", "arguments": {}, HANGUP: why })
}

/// The queue of the session being served, for a signal to end it through.
static SERVING: Mutex<Option<std::sync::mpsc::Sender<Value>>> = Mutex::new(None);
/// The signal this process was asked to end by; 0 for none.
static SIGNALLED: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// `SIGTERM`, `SIGINT` or `SIGHUP` (`engine::lifeline::on_termination_signals`): the session
/// being served is ended as a hangup, and this process exits once it has. With no session,
/// or on a second signal (the first's ending is stuck), it exits at once; a program it
/// launched is then ended by its watchdog (`watchdog.rs`).
pub fn on_signal(sig: i32) {
    let first = SIGNALLED.swap(sig, Ordering::SeqCst) == 0;
    let session = SERVING.lock().unwrap().clone();
    match session {
        Some(queue) if first && queue.send(hangup(&format!("signal {sig}"))).is_ok() => {}
        _ => std::process::exit(128 + sig),
    }
}

/// What this process exits with once its sessions are over: 128 and the signal it was ended
/// by, as a shell reports a process a signal ended, or `code`.
fn exit_code(code: i32) -> i32 {
    match SIGNALLED.load(Ordering::SeqCst) {
        0 => code,
        sig => 128 + sig,
    }
}

/// DAP over this process's stdin and stdout: what launch.json spawns.
pub fn serve(log: Option<&str>) -> i32 {
    match protocol_handles() {
        Ok((input, output)) => exit_code(serve_on(Box::new(input), Box::new(output), log)),
        Err(e) => {
            eprintln!("hexdbg: the protocol's stdin and stdout could not be duplicated: {e}");
            1
        }
    }
}

/// DAP over TCP (`--server`, netcoredbg's spelling, and the port it defaults to): what a
/// client's `debugServer` setting connects to, or a remote machine's forwarded port. One
/// session at a time, each with an engine of its own; the next connection is taken when one
/// ends. Bound to the loopback interface only: the protocol launches programs, and reaching
/// it from another machine is a port forward's decision (`ssh -L`), not this process's.
pub fn serve_tcp(port: u16, log: Option<&str>) -> i32 {
    let listener = match std::net::TcpListener::bind(("127.0.0.1", port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("hexdbg: cannot listen on 127.0.0.1:{port}: {e}");
            return 1;
        }
    };
    eprintln!("hexdbg: listening for DAP on 127.0.0.1:{}", listener.local_addr().map(|a| a.port()).unwrap_or(port));
    for stream in listener.incoming() {
        let stream = match stream {
            Ok(s) => s,
            Err(e) => {
                eprintln!("hexdbg: accept failed: {e}");
                continue;
            }
        };
        let _ = stream.set_nodelay(true);
        let input = match stream.try_clone() {
            Ok(i) => i,
            Err(e) => {
                eprintln!("hexdbg: {e}");
                continue;
            }
        };
        // The session's writer lives as long as its event thread does, so the connection is
        // closed here, not by a drop, when the session ends.
        let closer = stream.try_clone().ok();
        serve_on(Box::new(input), Box::new(stream), log);
        if let Some(c) = closer {
            let _ = c.shutdown(std::net::Shutdown::Both);
        }
        if SIGNALLED.load(Ordering::SeqCst) != 0 {
            break;
        }
    }
    exit_code(0)
}

/// One DAP session over `input` and `output`, until the client disconnects or hangs up.
fn serve_on(input: Box<dyn std::io::Read + Send>, output: Box<dyn Write + Send>, log: Option<&str>) -> i32 {
    let log_file = log.and_then(|p| File::options().create(true).append(true).open(p).ok()).map(Mutex::new);
    let writer = Arc::new(Writer { out: Mutex::new(Box::new(std::io::BufWriter::new(output))), seq: AtomicI64::new(1), log: log_file, cancelled: Mutex::new(HashSet::new()) });

    let (engine, events) = match Engine::start() {
        Ok(e) => e,
        Err(e) => {
            eprintln!("hexdbg: {e}");
            return 1;
        }
    };
    let engine = Arc::new(Adapter {
        engine,
        writer: writer.clone(),
        sources: Mutex::new(HashMap::new()),
        references: Mutex::new(HashMap::new()),
        attached_by_pid: std::sync::atomic::AtomicBool::new(false),
        columns_from_1: std::sync::atomic::AtomicBool::new(true),
        in_flight: AtomicI64::new(0),
        source_map: Mutex::new(SourceMap::default()),
        run_in_terminal: std::sync::atomic::AtomicBool::new(false),
        configuration: Mutex::new(None),
        preferences: Mutex::new(engine::Preferences::default()),
        reverse: Mutex::new(HashMap::new()),
        start_debugging: std::sync::atomic::AtomicBool::new(false),
        child_settings: Mutex::new(None),
        memory_references: std::sync::atomic::AtomicBool::new(false),
        invalidated_event: std::sync::atomic::AtomicBool::new(false),
        plain_pending: Mutex::new(None),
        plain: Mutex::new(None),
        watchdog: Mutex::new(None),
    });

    // Engine events → DAP events, until the engine hangs up.
    {
        let adapter = engine.clone();
        std::thread::Builder::new()
            .name("hexdbg-events".into())
            .spawn(move || {
                while let Ok(ev) = events.recv() {
                    match ev {
                        DebugEvent::ChildProcess(child) => Adapter::open_child_session(&adapter, child),
                        ev => adapter.forward(ev),
                    }
                }
            })
            .expect("spawn event thread");
    }

    // Requests read but not yet answered, by seq, with their command: what a `cancel` can
    // still reach.
    let pending: Arc<Mutex<HashMap<i64, String>>> = Arc::default();
    let (queue, queued) = std::sync::mpsc::channel::<Value>();
    *SERVING.lock().unwrap() = Some(queue.clone());
    // A signal that came before the session could be reached ends it now.
    if SIGNALLED.load(Ordering::SeqCst) != 0 {
        let _ = queue.send(hangup("signal"));
    }
    {
        let adapter = engine.clone();
        let pending = pending.clone();
        std::thread::Builder::new()
            .name("hexdbg-reader".into())
            .spawn(move || {
                let mut input = BufReader::new(input);
                while let Some(request) = read_message(&mut input) {
                    adapter.writer.log("<-", &request);
                    if request["type"] == "response" {
                        // The client's answer to a request of ours (`runInTerminal`).
                        if let Some(waiter) = request["request_seq"].as_i64().and_then(|seq| adapter.reverse.lock().unwrap().remove(&seq)) {
                            let _ = waiter.send(request);
                        }
                        continue;
                    }
                    if request["type"] != "request" {
                        continue;
                    }
                    if request["command"] == "cancel" {
                        adapter.cancel(&request, &pending);
                        continue;
                    }
                    if let Some(seq) = request["seq"].as_i64() {
                        pending.lock().unwrap().insert(seq, request["command"].as_str().unwrap_or("").to_string());
                    }
                    if queue.send(request).is_err() {
                        return;
                    }
                }
                // The input ended (or stopped being DAP) without a `disconnect`: the client
                // has gone, and the session ends as its `disconnect` would have ended it.
                // Until 2026-12-20 this process exited here, leaving a launched program
                // running -- suspended, at a stop -- with its debugger gone.
                let _ = queue.send(hangup("the client's input closed"));
            })
            .expect("spawn reader thread");
    }

    while let Ok(request) = queued.recv() {
        let seq = request["seq"].as_i64().unwrap_or(0);
        let cancellable = cancellable(request["command"].as_str().unwrap_or(""));
        // In flight before the cancelled set is read: a `cancel` that misses one sees the other.
        engine.in_flight.store(seq, Ordering::SeqCst);
        engine.engine.issue_as(if cancellable { seq.max(0) as u64 } else { 0 });
        let done = if writer.cancelled.lock().unwrap().contains(&seq) {
            // Cancelled while it waited: answered `cancelled` without running.
            writer.fail(&request, engine::CANCELLED);
            false
        } else {
            engine.handle(&request)
        };
        engine.engine.issue_as(0);
        engine.in_flight.store(0, Ordering::SeqCst);
        pending.lock().unwrap().remove(&seq);
        if done {
            break;
        }
    }
    *SERVING.lock().unwrap() = None;
    0
}

/// The requests a `cancel` can stop: those that only read. A resume, a step, a write or a
/// launch may already have done what it was asked when the cancel arrives, so it is answered
/// for what it did; the `cancel` itself still succeeds, as DAP has it (a cancel is a hint).
fn cancellable(command: &str) -> bool {
    matches!(
        command,
        "evaluate" | "variables" | "stackTrace" | "scopes" | "threads" | "completions" | "stepInTargets" | "gotoTargets" | "exceptionInfo" | "modules" | "loadedSources" | "source" | "breakpointLocations" | "readMemory" | "disassemble"
    )
}

struct Adapter {
    engine: Engine,
    writer: Arc<Writer>,
    /// Whether this session began with `attach`, for the disconnect default.
    attached_by_pid: std::sync::atomic::AtomicBool,
    /// Absolute source paths as the client sent them, keyed by [`path_key`], so a frame's or
    /// a logpoint's `source.path` is spelled the way the client knows it. The PDB records
    /// whatever spelling the build ran under (`f:\` from one shell, `F:\` from another), and
    /// a client that compares paths as strings would not recognise its own file.
    sources: Mutex<HashMap<String, String>>,
    /// The client's `columnsStartAt1` (DAP's default is true), for the spans a completion
    /// answers in.
    columns_from_1: std::sync::atomic::AtomicBool,
    /// The client's `supportsMemoryReferences`: a value's `memoryReference` is sent only to a
    /// client that said it understands one.
    memory_references: std::sync::atomic::AtomicBool,
    /// The client's `supportsInvalidatedEvent`, for telling it its variables changed after
    /// a `writeMemory`.
    invalidated_event: std::sync::atomic::AtomicBool,
    /// The `sourceReference` of every document the engine serves the text of, keyed by
    /// [`path_key`], from the `loadedSource` events: so a breakpoint's or a logpoint's
    /// source names the same reference a frame's does.
    references: Mutex<HashMap<String, u32>>,
    /// The seq of the request being answered; 0 between requests.
    in_flight: AtomicI64,
    /// The configuration's `sourceFileMap` (`srcmap`).
    source_map: Mutex<SourceMap>,
    /// The session's preference settings (`engine::Preferences`), resolved at launch or
    /// attach against the settings file; the engine has its own copy. Read here:
    /// `logging.exceptions` (vsdbg's setting, on by default: a console line for every
    /// exception thrown); `logging.moduleLoad` (a console line for every module loaded, off
    /// by default here, unlike vsdbg -- the modules list and its events carry the same, and a
    /// line per framework assembly buries the program's own output);
    /// `logging.failedBreakpointConditions`, `enableWriteMemory` and
    /// `enableDebugConsoleAssignment`.
    preferences: Mutex<engine::Preferences>,
    /// The configuration the session launched or attached with, for a `restart` that sends
    /// none.
    configuration: Mutex<Option<Value>>,
    /// The client's `supportsRunInTerminalRequest`.
    run_in_terminal: std::sync::atomic::AtomicBool,
    /// Requests this adapter sent the client (`runInTerminal`), by seq, awaiting a response.
    reverse: Mutex<HashMap<i64, std::sync::mpsc::Sender<Value>>>,
    /// The client's `supportsStartDebuggingRequest`: it opens sessions this adapter asks for.
    start_debugging: std::sync::atomic::AtomicBool,
    /// With `autoAttachChildProcesses`: the configuration this session began with, which a
    /// child's session inherits its settings from (`children::INHERITED`), and whether it was
    /// a launch.
    child_settings: Mutex<Option<(Value, bool)>>,
    /// `noDebug` (`nodebug.rs`): the launch to start at `configurationDone`, then the
    /// program running without the debugger.
    plain_pending: Mutex<Option<LaunchConfig>>,
    plain: Mutex<Option<Arc<crate::nodebug::Run>>>,
    /// The watchdog of the program this session launched (`watchdog.rs`), whose stdin this
    /// adapter alone holds the write end of.
    watchdog: Mutex<Option<std::process::Child>>,
}

/// One file, one key: Windows paths compare without case and with either separator;
/// elsewhere a path is its own key.
fn path_key(path: &str) -> String {
    if cfg!(windows) {
        path.replace('/', "\\").to_lowercase()
    } else {
        path.to_string()
    }
}

impl Adapter {
    /// `sourceLinkOptions` and `symbolOptions` from a launch or attach configuration, handed
    /// to the engine ahead of the launch they apply to (`engine::symbols`); a shape it does
    /// not read is the launch's error.
    fn symbol_settings(&self, args: &Value) -> Result<(), String> {
        let settings = SymbolSettings::from_configuration(args)?;
        self.engine.request(Request::SymbolSettings(settings)).map(|_| ()).map_err(|e| e.to_string())
    }

    /// `path` as the client spelled it, when it sent the same file; otherwise where
    /// `sourceFileMap` puts it, or unchanged.
    fn client_spelling(&self, path: &str) -> String {
        if let Some(spelled) = self.sources.lock().unwrap().get(&path_key(path)).cloned() {
            return spelled;
        }
        self.source_map.lock().unwrap().to_local(path).unwrap_or_else(|| path.to_string())
    }

    /// A path the client sent, as the PDB spells it: back through `sourceFileMap`.
    fn built_path(&self, path: &str) -> String {
        self.source_map.lock().unwrap().to_built(path).unwrap_or_else(|| path.to_string())
    }

    /// A column the client sent, 1-based as the PDB and the engine count.
    fn engine_column(&self, column: u32) -> u32 {
        column + u32::from(!self.columns_from_1.load(Ordering::Relaxed))
    }

    /// A 1-based column, as the client counts.
    fn client_column(&self, column: u32) -> u32 {
        column - u32::from(!self.columns_from_1.load(Ordering::Relaxed) && column > 0)
    }

    /// The preference settings (`engine::Preferences`: the configuration's, else the settings
    /// file's, else the recorded answers), kept for the session and handed to the engine
    /// ahead of the launch or attach they apply to; a value of the wrong shape is the
    /// launch's error. A session that withdraws `writeMemory` tells the client so now, with
    /// DAP's `capabilities` event: `initialize` answered before any configuration came.
    fn take_preferences(&self, args: &Value) -> Result<(), String> {
        let preferences = engine::Preferences::for_session(args).map_err(|e| e.to_string())?;
        self.engine.request(Request::Preferences(preferences.clone())).map_err(|e| e.to_string())?;
        if !preferences.write_memory {
            self.writer.event("capabilities", json!({ "capabilities": { "supportsWriteMemoryRequest": false } }));
        }
        *self.preferences.lock().unwrap() = preferences;
        Ok(())
    }

    /// One of the session's preference settings.
    fn preference<T>(&self, f: impl FnOnce(&engine::Preferences) -> T) -> T {
        f(&self.preferences.lock().unwrap())
    }

    /// The configuration's settings for what the client is shown -- `sourceFileMap` (the
    /// `logging` lines are preferences, `take_preferences`) -- kept for the session; false
    /// when the request was refused for one.
    fn take_console_settings(&self, request: &Value) -> bool {
        match SourceMap::parse(&request["arguments"]["sourceFileMap"]) {
            Ok(map) => {
                *self.source_map.lock().unwrap() = map;
                true
            }
            Err(e) => {
                self.writer.fail(request, &e);
                false
            }
        }
    }

    /// DAP's `Source` for a document: its name, its path as the client spells it, and the
    /// `sourceReference` the text is asked for by when the engine serves it -- `reference`
    /// when the engine gave one with the answer, else the one its `loadedSource` event did.
    fn source_json(&self, path: &str, reference: Option<u32>) -> Value {
        let path = self.client_spelling(path);
        let name = path.rsplit(['/', '\\']).next().unwrap_or(&path).to_string();
        let mut source = json!({ "name": name, "path": path });
        if let Some(r) = reference.or_else(|| self.references.lock().unwrap().get(&path_key(&path)).copied()) {
            source["sourceReference"] = json!(r);
        }
        source
    }

    fn breakpoints_body(&self, reply: &Reply) -> Option<Value> {
        match reply {
            Reply::Breakpoints(statuses) => Some(json!({ "breakpoints": statuses.iter().map(|s| self.breakpoint_json(s)).collect::<Vec<_>>() })),
            _ => None,
        }
    }

    /// DAP's `Breakpoint`: `line` and `message` only when there is one to give, and the
    /// document a spelled path bound to, which is the resolve question's answer.
    fn breakpoint_json(&self, s: &BreakpointStatus) -> Value {
        let mut b = json!({ "id": s.id, "verified": s.verified });
        if let Some(l) = s.line {
            b["line"] = json!(l);
        }
        if let Some(c) = s.column {
            b["column"] = json!(self.client_column(c));
        }
        if let Some(m) = &s.message {
            b["message"] = json!(m);
        }
        if let Some(path) = &s.source {
            b["source"] = self.source_json(path, None);
        }
        b
    }

    /// DAP `cancel`, on the reader thread: a cancellable request still pending is answered
    /// `cancelled` -- at once if it has not started, and through the engine if it is running,
    /// which aborts the func-eval it is waiting on. The cancel itself always succeeds.
    fn cancel(&self, request: &Value, pending: &Mutex<HashMap<i64, String>>) {
        if let Some(target) = request["arguments"]["requestId"].as_i64() {
            let reachable = pending.lock().unwrap().get(&target).is_some_and(|command| cancellable(command));
            if reachable {
                self.writer.cancelled.lock().unwrap().insert(target);
                if self.in_flight.load(Ordering::SeqCst) == target {
                    self.engine.cancel(target as u64);
                }
            }
        }
        self.writer.respond(request, None);
    }

    /// A request to the client, and its response; `None` when none comes within `wait`.
    fn ask_client(&self, command: &str, arguments: Value, wait: std::time::Duration) -> Option<Value> {
        let (tx, rx) = std::sync::mpsc::channel();
        {
            // The seq this message will take is read under the wire's lock, which
            // `write_locked` takes it under, so the waiter is in place before the response
            // can arrive.
            let mut out = self.writer.out.lock().unwrap();
            let seq = self.writer.seq.load(Ordering::Relaxed);
            self.reverse.lock().unwrap().insert(seq, tx);
            self.writer.write_locked(&mut **out, json!({ "type": "request", "command": command, "arguments": arguments }));
        }
        rx.recv_timeout(wait).ok()
    }

    /// `autoAttachChildProcesses` (`children.rs`; off by default): watch the debuggee for the
    /// .NET processes it starts, when the client can open sessions for them. Asked of a client
    /// that cannot, or on a system it is not built for, the session goes on without it and
    /// says so on the console; a value that is not a boolean is the launch's error.
    fn child_watching(&self, args: &Value, launched: bool) -> Result<(), String> {
        let on = match &args["autoAttachChildProcesses"] {
            Value::Null => false,
            Value::Bool(b) => *b,
            other => return Err(format!("autoAttachChildProcesses {other} in the configuration is not true or false")),
        };
        let refusal = if !on {
            None
        } else if cfg!(not(any(target_os = "linux", target_os = "macos"))) {
            Some("child processes are debugged on Linux and macOS only")
        } else if !self.start_debugging.load(Ordering::Relaxed) {
            Some("the client does not open sessions for child processes (supportsStartDebuggingRequest)")
        } else {
            None
        };
        if let Some(why) = refusal {
            self.writer.event("output", json!({ "category": "console", "output": format!("hexdbg: autoAttachChildProcesses: {why}; only this process is debugged.\n") }));
        }
        let watch = on && refusal.is_none();
        *self.child_settings.lock().unwrap() = watch.then(|| (args.clone(), launched));
        self.engine.request(Request::AutoAttachChildren(watch)).map(|_| ()).map_err(|e| e.to_string())
    }

    /// A child the engine found (`DebugEvent::ChildProcess`): ask the client to open a session
    /// for it (`startDebugging`), and let it go when that session's adapter says it has
    /// attached, the client refuses, or the hold runs out. On its own thread: the client
    /// answers only once the child's session has started, and events keep flowing meanwhile.
    fn open_child_session(adapter: &Arc<Adapter>, child: engine::ChildProcess) {
        let adapter = adapter.clone();
        let fallback = child.clone();
        let spawned = std::thread::Builder::new().name("hexdbg-child".into()).spawn(move || {
            let console = |text: String| adapter.writer.event("output", json!({ "category": "console", "output": text }));
            let Some((parent, launched)) = adapter.child_settings.lock().unwrap().clone() else {
                child.abandon();
                return;
            };
            let name = child.name();
            let rendezvous = if child.at_startup {
                match crate::children::Rendezvous::listen() {
                    Ok(r) => Some(r),
                    Err(e) => {
                        console(format!("hexdbg: child process {} ({name}): no rendezvous for its session ({e}); it is let go and attached to running.\n", child.pid));
                        child.abandon();
                        None
                    }
                }
            } else {
                console(format!("hexdbg: child process {} ({name}) was found with its runtime already started; what it ran before its session attached was not debugged.\n", child.pid));
                None
            };
            let addr = rendezvous.as_ref().map(|r| r.addr());
            let config = crate::children::child_configuration(&parent, &name, child.pid, addr.as_deref().zip(rendezvous.as_ref().map(|r| r.token.as_str())), launched);
            let deadline = std::time::Instant::now() + engine::CHILD_HOLD;
            // The child's adapter calls back before the client answers (it answers once that
            // session's attach has), so the wait for it runs beside the request.
            let released = rendezvous.map(|r| {
                let child = child.clone();
                std::thread::spawn(move || match r.wait(deadline) {
                    Some(true) => child.release(),
                    _ => child.abandon(),
                })
            });
            match adapter.ask_client("startDebugging", json!({ "request": "attach", "configuration": config }), engine::CHILD_HOLD) {
                Some(answer) if answer["success"] == true => {}
                answer => {
                    let why = answer.as_ref().and_then(|a| a["message"].as_str().map(str::to_string)).unwrap_or_else(|| format!("no answer within {} s", engine::CHILD_HOLD.as_secs()));
                    console(format!("hexdbg: the client did not open a session for child process {} ({name}): {why}; it runs undebugged.\n", child.pid));
                    child.abandon();
                }
            }
            if let Some(waiter) = released {
                let _ = waiter.join();
            }
        });
        if spawned.is_err() {
            // No thread: the child is let go rather than left held.
            fallback.abandon();
        }
    }

    /// `noDebug` (`nodebug.rs`): the program is run, not debugged. Under the internal
    /// console it starts at `configurationDone`, as a debugged launch is released there; in a
    /// terminal the client starts it now, with no launcher in front of it, and the session
    /// ends when the process the client reports does.
    fn launch_plain(&self, request: &Value, cfg: LaunchConfig) {
        let argv = match engine::program_argv(&cfg) {
            Ok(argv) => argv,
            Err(e) => return self.writer.fail(request, &e.to_string()),
        };
        let kind = match request["arguments"]["console"].as_str().unwrap_or("internalConsole") {
            "internalConsole" => None,
            "integratedTerminal" => Some("integrated"),
            "externalTerminal" => Some("external"),
            other => return self.writer.fail(request, &format!("console \"{other}\" in the launch configuration is not one of internalConsole, integratedTerminal, externalTerminal")),
        };
        let Some(kind) = kind.filter(|_| self.run_in_terminal.load(Ordering::Relaxed)) else {
            if kind.is_some() {
                self.writer.event("output", json!({ "category": "console", "output": "hexdbg: the client does not run programs in a terminal (supportsRunInTerminalRequest); the program's output is shown here instead.\n" }));
            }
            *self.plain_pending.lock().unwrap() = Some(cfg);
            return self.writer.respond(request, None);
        };
        let cwd = cfg.cwd.clone().or_else(|| cfg.program.parent().map(|p| p.to_path_buf())).unwrap_or_default();
        let env: serde_json::Map<String, Value> = cfg.env.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
        let title = cfg.program.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let answer = self.ask_client("runInTerminal", json!({ "kind": kind, "title": title, "cwd": cwd.to_string_lossy(), "args": argv, "env": env }), crate::terminal::CALL_BACK);
        match answer {
            Some(a) if a["success"] == true => {
                self.writer.respond(request, None);
                let pid = a["body"]["processId"].as_u64().map(|p| p as u32);
                let writer = self.writer.clone();
                // The session lasts as long as the process the client started, when it says
                // which one; otherwise it ends now and the program runs on in its terminal.
                let _ = std::thread::Builder::new().name("hexdbg-nodebug-terminal".into()).spawn(move || {
                    if let Some(pid) = pid {
                        while engine::process_alive(pid) {
                            std::thread::sleep(std::time::Duration::from_millis(200));
                        }
                    }
                    writer.event("terminated", json!({}));
                });
            }
            Some(a) => self.writer.fail(request, &format!("the client could not run the program in a terminal: {}", a["message"].as_str().unwrap_or("no reason given"))),
            None => self.writer.fail(request, &format!("the client did not answer runInTerminal within {} s", crate::terminal::CALL_BACK.as_secs())),
        }
    }

    /// The `noDebug` program started, its output and its end sent to the client.
    fn start_plain(&self, cfg: &LaunchConfig) {
        let writer = self.writer.clone();
        let emit: crate::nodebug::Emit = Arc::new(move |name, body| writer.event(name, body));
        let started = engine::program_argv(cfg).map_err(|e| e.to_string()).and_then(|argv| crate::nodebug::start(&argv, cfg.cwd.as_deref(), &cfg.env, emit).map_err(|e| e.to_string()));
        match started {
            Ok(run) => *self.plain.lock().unwrap() = Some(run),
            Err(e) => {
                self.writer.event("output", json!({ "category": "console", "output": format!("hexdbg: could not run {}: {e}\n", cfg.program.display()) }));
                self.writer.event("terminated", json!({}));
            }
        }
    }

    /// `console: integratedTerminal` / `externalTerminal` (`terminal.rs`): the client runs
    /// this binary as a launcher in a terminal, the launcher calls back with its pid and
    /// waits, and the engine launches into it.
    fn launch_in_terminal(&self, cfg: LaunchConfig, kind: &str) -> engine::Result<Reply> {
        let argv = engine::program_argv(&cfg)?;
        let call_back = crate::terminal::CallBack::listen()?;
        let me = std::env::current_exe()?;
        let mut args = vec![me.to_string_lossy().into_owned(), "--launch-held".into(), call_back.addr(), call_back.token.clone(), "--".into()];
        args.extend(argv);
        let cwd = cfg.cwd.clone().or_else(|| cfg.program.parent().map(|p| p.to_path_buf())).unwrap_or_default();
        let env: serde_json::Map<String, Value> = cfg.env.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
        let title = cfg.program.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let deadline = std::time::Instant::now() + crate::terminal::CALL_BACK;
        let answer = self
            .ask_client("runInTerminal", json!({ "kind": kind, "title": title, "cwd": cwd.to_string_lossy(), "args": args, "env": env }), crate::terminal::CALL_BACK)
            .ok_or_else(|| Error::Message(format!("the client did not answer runInTerminal within {} s", crate::terminal::CALL_BACK.as_secs())))?;
        if answer["success"] != true {
            return Err(Error::Message(format!("the client could not run the program in a terminal: {}", answer["message"].as_str().unwrap_or("no reason given"))));
        }
        let held = call_back.accept(deadline).map_err(Error::Message)?;
        self.engine.request(Request::LaunchHeld(cfg, held))
    }

    /// A `launch` configuration read into the engine's: `funcEval`, the symbol, console and
    /// `sourceFileMap` settings (kept for the session), `envFile`. `Err(Some)` is the
    /// refusal to send; `Err(None)` means one was already sent.
    fn launch_config(&self, request: &Value) -> Result<LaunchConfig, Option<String>> {
        let args = &request["arguments"];
        let func_eval = func_eval_overrides(args)?;
        self.symbol_settings(args)?;
        self.take_preferences(args)?;
        if !self.take_console_settings(request) {
            return Err(None);
        }
        let program = PathBuf::from(args["program"].as_str().unwrap_or(""));
        let env: Vec<(String, String)> = args["env"].as_object().map(|o| o.iter().filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string()))).collect()).unwrap_or_default();
        // `envFile` (`envfile.rs`): read now, so a bad file is the launch's error.
        let env = match non_empty(&args["envFile"]) {
            None => env,
            // Relative to the configuration's `cwd` when it has one.
            Some(path) => match std::fs::read_to_string(args["cwd"].as_str().filter(|c| !c.is_empty()).map_or(PathBuf::from(&path), |c| PathBuf::from(c).join(&path))).map_err(|e| e.to_string()).and_then(|text| crate::envfile::parse(&text)) {
                Ok(file) => crate::envfile::merge(file, env),
                Err(e) => return Err(Some(format!("envFile {path}: {e}"))),
            },
        };
        Ok(LaunchConfig {
            program,
            args: args["args"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default(),
            cwd: args["cwd"].as_str().filter(|s| !s.is_empty()).map(PathBuf::from),
            env,
            stop_at_entry: args["stopAtEntry"].as_bool().unwrap_or(false),
            just_my_code: args["justMyCode"].as_bool().unwrap_or(true),
            step_filtering: args["enableStepFiltering"].as_bool().unwrap_or(true),
            func_eval,
        })
    }

    /// Returns true when the session is over and the loop should exit.
    fn handle(&self, request: &Value) -> bool {
        let command = request["command"].as_str().unwrap_or("");
        let args = &request["arguments"];
        match command {
            "initialize" => {
                self.run_in_terminal.store(args["supportsRunInTerminalRequest"].as_bool().unwrap_or(false), Ordering::Relaxed);
                self.start_debugging.store(args["supportsStartDebuggingRequest"].as_bool().unwrap_or(false), Ordering::Relaxed);
                self.columns_from_1.store(args["columnsStartAt1"].as_bool().unwrap_or(true), std::sync::atomic::Ordering::Relaxed);
                self.memory_references.store(args["supportsMemoryReferences"].as_bool().unwrap_or(false), Ordering::Relaxed);
                self.invalidated_event.store(args["supportsInvalidatedEvent"].as_bool().unwrap_or(false), Ordering::Relaxed);
                self.writer.respond(
                    request,
                    Some(json!({
                        "supportsConfigurationDoneRequest": true,
                        "supportsCancelRequest": true,
                        "supportsFunctionBreakpoints": true,
                        "supportsConditionalBreakpoints": true,
                        "supportsHitConditionalBreakpoints": true,
                        "supportsLogPoints": true,
                        "supportsBreakpointLocationsRequest": true,
                        "supportsEvaluateForHovers": true,
                        "supportsSetVariable": true,
                        "supportsSetExpression": true,
                        "supportsTerminateRequest": true,
                        "supportTerminateDebuggee": true,
                        "supportsExceptionInfoRequest": true,
                        "supportsExceptionFilterOptions": true,
                        "supportsDelayedStackTraceLoading": true,
                        "supportsVariablePaging": true,
                        "supportsValueFormattingOptions": true,
                        "supportsCompletionsRequest": true,
                        "supportsStepInTargetsRequest": true,
                        "supportsModulesRequest": true,
                        "supportsLoadedSourcesRequest": true,
                        // Set next statement: VS Code's "Jump to Cursor".
                        "supportsGotoTargetsRequest": true,
                        "supportsRestartFrame": true,
                        "supportsRestartRequest": true,
                        // A value's bytes: VS Code's "View Binary Data". A write is checked
                        // against what this stop showed (`engine::memory`).
                        "supportsReadMemoryRequest": true,
                        "supportsWriteMemoryRequest": true,
                        // The JIT's code for the methods a stop can name, decoded; every
                        // frame carries its native instruction pointer (`engine::disasm`).
                        "supportsDisassembleRequest": true,
                        // `granularity: "instruction"` on next/stepIn/stepOut, and
                        // breakpoints at an instruction of the disassembly.
                        "supportsSteppingGranularity": true,
                        "supportsInstructionBreakpoints": true,
                        // The two filters every .NET adapter offers, with vsdbg's ids and
                        // defaults: a client that enables nothing gets user-unhandled.
                        "exceptionBreakpointFilters": [
                            {
                                "filter": "all",
                                "label": "All Exceptions",
                                "description": "Break when any exception is thrown, handled or not.",
                                "default": false,
                                "supportsCondition": true,
                                "conditionDescription": "Full exception type names separated by spaces or commas; a leading ! breaks on every type except those listed.",
                            },
                            {
                                "filter": "user-unhandled",
                                "label": "User-Unhandled Exceptions",
                                "description": "Break when an exception thrown in user code is about to be handled outside it.",
                                "default": true,
                                "supportsCondition": true,
                                "conditionDescription": "Full exception type names separated by spaces or commas; a leading ! breaks on every type except those listed.",
                            },
                        ],
                    })),
                );
                self.writer.event("initialized", json!({}));
                false
            }
            "launch" => {
                let cfg = match self.launch_config(request) {
                    Ok(cfg) => cfg,
                    Err(e) => {
                        if let Some(e) = e {
                            self.writer.fail(request, &e);
                        }
                        return false;
                    }
                };
                *self.configuration.lock().unwrap() = Some(args.clone());
                if let Some(line) = crate::settings::ignored_line(args, true) {
                    self.writer.event("output", json!({ "category": "console", "output": line }));
                }
                if args["noDebug"] == true {
                    self.launch_plain(request, cfg);
                    return false;
                }
                if let Err(e) = self.child_watching(args, true) {
                    self.writer.fail(request, &e);
                    return false;
                }
                match args["console"].as_str().unwrap_or("internalConsole") {
                    kind @ ("integratedTerminal" | "externalTerminal") => {
                        let refusal = if !cfg!(unix) {
                            Some("a launch in a terminal is not supported on this system yet")
                        } else if !self.run_in_terminal.load(Ordering::Relaxed) {
                            Some("the client does not run programs in a terminal (supportsRunInTerminalRequest)")
                        } else {
                            None
                        };
                        match refusal {
                            None => {
                                let launched = self.launch_in_terminal(cfg, if kind == "integratedTerminal" { "integrated" } else { "external" });
                                self.reply(request, launched, |_| None);
                                return false;
                            }
                            Some(why) => self.writer.event("output", json!({ "category": "console", "output": format!("hexdbg: console \"{kind}\": {why}; the program's output is shown here instead.\n") })),
                        }
                    }
                    "internalConsole" => {}
                    other => {
                        self.writer.fail(request, &format!("console \"{other}\" in the launch configuration is not one of internalConsole, integratedTerminal, externalTerminal"));
                        return false;
                    }
                }
                self.reply(request, self.engine.request(Request::Launch(cfg)), |_| None);
                false
            }
            "attach" => {
                if let Some(line) = crate::settings::ignored_line(args, false) {
                    self.writer.event("output", json!({ "category": "console", "output": line }));
                }
                // `processId` as a number or, as some clients send it, a numeric string.
                let pid = args["processId"].as_u64().or_else(|| args["processId"].as_str().and_then(|s| s.trim().parse().ok()));
                // Or by `processName`: the one process that answers to it (`engine::procs`).
                let pid = match (pid, args["processName"].as_str()) {
                    (Some(pid), _) => pid,
                    (None, Some(name)) => match engine::find_process_by_name(name) {
                        Ok(pid) => u64::from(pid),
                        Err(e) => {
                            self.writer.fail(request, &e.to_string());
                            return false;
                        }
                    },
                    (None, None) => {
                        self.writer.fail(request, "attach needs a processId or a processName");
                        return false;
                    }
                };
                let just_my_code = args["justMyCode"].as_bool().unwrap_or(true);
                let step_filtering = args["enableStepFiltering"].as_bool().unwrap_or(true);
                let func_eval = match func_eval_overrides(args) {
                    Ok(o) => o,
                    Err(e) => {
                        self.writer.fail(request, &e);
                        return false;
                    }
                };
                if let Err(e) = self.symbol_settings(args).and_then(|()| self.take_preferences(args)) {
                    self.writer.fail(request, &e);
                    return false;
                }
                if !self.take_console_settings(request) {
                    return false;
                }
                if let Err(e) = self.child_watching(args, false) {
                    self.writer.fail(request, &e);
                    return false;
                }
                // A child's session, opened by its parent's adapter (`children.rs`): a child of
                // a launched program goes with it, as the program does; one of an attached
                // program is detached from, as that program is.
                let private = &args[crate::children::PRIVATE_KEY];
                self.attached_by_pid.store(!private["parentLaunched"].as_bool().unwrap_or(false), Ordering::Relaxed);
                *self.configuration.lock().unwrap() = Some(args.clone());
                let attached = self.engine.request(Request::Attach { pid: pid as u32, just_my_code, step_filtering, func_eval });
                // Attached or not, the parent's adapter lets the child go now: held any
                // longer it would only hang.
                if let Err(e) = crate::children::release_parent_hold(private, attached.is_ok()) {
                    self.writer.event("output", json!({ "category": "console", "output": format!("hexdbg: could not tell the parent's debugger that this process is attached ({e}); it lets the process go after {} s\n", engine::CHILD_HOLD.as_secs()) }));
                }
                self.reply(request, attached, |_| None);
                false
            }
            "setBreakpoints" => {
                let path = args["source"]["path"].as_str().unwrap_or("").to_string();
                // `breakpoints` with a `condition`, `hitCondition` and `logMessage` per
                // entry when the client gives them, an empty string meaning none as VS
                // Code sends it; the older `lines` array when that is all it sent.
                let breakpoints: Vec<LineBreakpoint> = match args["breakpoints"].as_array() {
                    Some(bps) => bps
                        .iter()
                        .filter_map(|b| {
                            b["line"].as_u64().map(|l| LineBreakpoint {
                                line: l as u32,
                                // An inline breakpoint (VS Code's Shift+F9), 1-based for the engine.
                                column: b["column"].as_u64().map(|c| self.engine_column(c as u32)),
                                condition: non_empty(&b["condition"]),
                                hit_condition: non_empty(&b["hitCondition"]),
                                log_message: non_empty(&b["logMessage"]),
                            })
                        })
                        .collect(),
                    None => args["lines"]
                        .as_array()
                        .map(|a| a.iter().filter_map(|v| v.as_u64().map(|l| LineBreakpoint { line: l as u32, ..Default::default() })).collect())
                        .unwrap_or_default(),
                };
                // Only an absolute spelling names one file; `../Program.cs` is left to the
                // engine's resolve and never replaces the PDB's name in an answer.
                // Under `sourceFileMap` the engine is asked for the path the PDB knows, and its
                // answers are spelled back as the client sent it.
                let built = self.built_path(&path);
                if std::path::Path::new(&path).is_absolute() {
                    self.sources.lock().unwrap().insert(path_key(&built), path.clone());
                }
                let path = built;
                self.reply(request, self.engine.request(Request::SetBreakpoints { path, breakpoints }), |r| self.breakpoints_body(r));
                false
            }
            "setFunctionBreakpoints" => {
                // `name` as the client spelled it, `condition` and `hitCondition` when
                // given; the engine reads all three.
                let requests: Vec<FunctionBreakpoint> = args["breakpoints"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|b| FunctionBreakpoint {
                                name: b["name"].as_str().unwrap_or("").to_string(),
                                condition: non_empty(&b["condition"]),
                                hit_condition: non_empty(&b["hitCondition"]),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                self.reply(request, self.engine.request(Request::SetFunctionBreakpoints(requests)), |r| self.breakpoints_body(r));
                false
            }
            "breakpointLocations" => {
                // `line` and an optional `endLine`; columns are not read, since a
                // breakpoint binds by line and the answer says which column it lands on.
                let path = self.built_path(args["source"]["path"].as_str().unwrap_or(""));
                let line = args["line"].as_u64().unwrap_or(0) as u32;
                let end_line = args["endLine"].as_u64().map(|l| l as u32);
                self.reply(request, self.engine.request(Request::BreakpointLocations { path, line, end_line }), |r| match r {
                    Reply::BreakpointLocations(locations) => Some(json!({
                        "breakpoints": locations.iter().map(|l| json!({ "line": l.line, "column": l.column, "endLine": l.end_line, "endColumn": l.end_column })).collect::<Vec<_>>()
                    })),
                    _ => None,
                });
                false
            }
            "setExceptionBreakpoints" => {
                // `filters` and `filterOptions` are additive; the response lists one
                // breakpoint per entry, in that order, as the specification asks.
                let mut filters: Vec<ExceptionFilter> = args["filters"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|v| v.as_str()).map(|id| ExceptionFilter { id: id.to_string(), condition: None }).collect())
                    .unwrap_or_default();
                if let Some(options) = args["filterOptions"].as_array() {
                    filters.extend(options.iter().map(|o| ExceptionFilter {
                        id: o["filterId"].as_str().unwrap_or("").to_string(),
                        condition: o["condition"].as_str().map(str::to_string),
                    }));
                }
                let count = filters.len();
                self.reply(request, self.engine.request(Request::SetExceptionBreakpoints(filters)), move |_| {
                    Some(json!({ "breakpoints": (0..count).map(|_| json!({ "verified": true })).collect::<Vec<_>>() }))
                });
                false
            }
            "exceptionInfo" => {
                let thread_id = args["threadId"].as_u64().unwrap_or(0) as u32;
                self.reply(request, self.engine.request(Request::ExceptionInfo { thread_id }), |r| match r {
                    Reply::ExceptionInfo(info) => Some(json!({
                        "exceptionId": info.exception_id,
                        "description": info.description,
                        "breakMode": info.break_mode,
                        "details": exception_details_json(&info.details),
                    })),
                    _ => None,
                });
                false
            }
            "configurationDone" => {
                if let Some(cfg) = self.plain_pending.lock().unwrap().take() {
                    self.writer.respond(request, None);
                    self.start_plain(&cfg);
                    return false;
                }
                self.reply(request, self.engine.request(Request::ConfigurationDone), |_| None);
                false
            }
            "threads" => {
                self.reply(request, self.engine.request(Request::Threads), |r| match r {
                    Reply::Threads(threads) => Some(json!({
                        "threads": threads.iter().map(|t| json!({ "id": t.id, "name": t.name })).collect::<Vec<_>>()
                    })),
                    _ => None,
                });
                false
            }
            "stackTrace" => {
                let thread_id = args["threadId"].as_u64().unwrap_or(0) as u32;
                let start = args["startFrame"].as_u64().unwrap_or(0) as usize;
                let levels = args["levels"].as_u64().unwrap_or(0) as usize;
                self.reply(request, self.engine.request(Request::StackTrace { thread_id, start, levels }), |r| match r {
                    Reply::StackTrace { frames, total } => Some(json!({
                        "stackFrames": frames.iter().enumerate().map(|(i, f)| {
                            let mut frame = json!({ "id": f.id, "name": f.name, "line": f.line, "column": f.column });
                            // `restartFrame` takes the top frame only (`Controller::restart_frame`).
                            frame["canRestart"] = json!(start == 0 && i == 0 && f.source.is_some());
                            if f.end_line > 0 {
                                frame["endLine"] = json!(f.end_line);
                                frame["endColumn"] = json!(f.end_column);
                            }
                            if let Some(path) = &f.source {
                                frame["source"] = self.source_json(path, f.source_reference);
                            }
                            if let Some(ip) = f.instruction_pointer {
                                frame["instructionPointerReference"] = json!(memory_reference_text(ip));
                            }
                            frame
                        }).collect::<Vec<_>>(),
                        "totalFrames": total,
                    })),
                    _ => None,
                });
                false
            }
            "scopes" => {
                let frame_id = args["frameId"].as_u64().unwrap_or(0) as u32;
                self.reply(request, self.engine.request(Request::Scopes { frame_id }), |r| match r {
                    Reply::Scopes(scopes) => Some(json!({
                        "scopes": scopes.iter().map(|s| {
                            let mut scope = json!({
                                "name": s.name, "variablesReference": s.reference, "expensive": s.expensive, "namedVariables": s.named,
                            });
                            // `registers` (`showRegisters`), DAP's own hint; and hexdbg's
                            // extension for a set that lists only what an unwind restores.
                            if let Some(hint) = s.presentation_hint {
                                scope["presentationHint"] = json!(hint);
                            }
                            if s.partial {
                                scope["hexdbgPartial"] = json!(true);
                            }
                            scope
                        }).collect::<Vec<_>>()
                    })),
                    _ => None,
                });
                false
            }
            "variables" => {
                let reference = args["variablesReference"].as_u64().unwrap_or(0) as u32;
                let start = args["start"].as_u64().unwrap_or(0) as usize;
                let count = args["count"].as_u64().filter(|&c| c > 0).map(|c| c as usize);
                let inner = Request::Variables { reference, start, count };
                self.reply(request, self.engine.request(formatted(args, inner)), |r| match r {
                    Reply::Variables(vars) => Some(json!({ "variables": vars.iter().map(|v| self.variable_json(v)).collect::<Vec<_>>() })),
                    _ => None,
                });
                false
            }
            "evaluate" => {
                let expression = args["expression"].as_str().unwrap_or("").to_string();
                let frame_id = args["frameId"].as_u64().map(|f| f as u32);
                // `repl` is the user asking; the func-eval setting's `onRequest` runs
                // program code for it and for nothing else implicit.
                let context = EvalContext::from_dap(args["context"].as_str());
                // `enableDebugConsoleAssignment` (question 9; off by default): `x = 5` typed in
                // the Debug Console is `setExpression`'s write, by the same request -- C#'s
                // conversions, the same refusals -- answered with the value read back. Only
                // the `repl` context: a watch or a hover never writes.
                if args["context"].as_str() == Some("repl") && self.preference(|p| p.debug_console_assignment) {
                    if let Some((target, value)) = engine::eval::top_level_assignment(&expression) {
                        let wrote = self.engine.request(Request::SetExpression { expression: target, value, frame_id });
                        let written = wrote.is_ok();
                        self.reply(request, wrote, |r| match r {
                            Reply::Evaluate(v) => Some(self.evaluate_json(v)),
                            _ => None,
                        });
                        // The client re-reads its variables after a `setExpression`; after an
                        // `evaluate` it has to be told they changed.
                        if written && self.invalidated_event.load(Ordering::Relaxed) {
                            self.writer.event("invalidated", json!({ "areas": ["variables"] }));
                        }
                        return false;
                    }
                }
                let inner = Request::Evaluate { expression, frame_id, context };
                self.reply(request, self.engine.request(formatted(args, inner)), |r| match r {
                    Reply::Evaluate(v) => Some(self.evaluate_json(v)),
                    _ => None,
                });
                false
            }
            "continue" => {
                self.reply_before_events(request, || self.engine.request(Request::Continue), |_| Some(json!({ "allThreadsContinued": true })));
                false
            }
            "next" | "stepIn" | "stepOut" => {
                let kind = match command {
                    "next" => StepKind::Over,
                    "stepIn" => StepKind::Into,
                    _ => StepKind::Out,
                };
                let thread_id = args["threadId"].as_u64().unwrap_or(0) as u32;
                // `stepIn` with a `targetId` from `stepInTargets`: into that call only. A step
                // of one instruction (the disassembly view's) is the machine's: no target.
                let step = match (kind, args["targetId"].as_u64(), args["granularity"].as_str()) {
                    (_, _, Some("instruction")) => Request::StepInstruction { kind, thread_id },
                    (StepKind::Into, Some(target_id), _) => Request::StepInTarget { thread_id, target_id: target_id as u32 },
                    _ => Request::Step { kind, thread_id },
                };
                self.reply_before_events(request, || self.engine.request(step), |_| None);
                false
            }
            "stepInTargets" => {
                let frame_id = args["frameId"].as_u64().unwrap_or(0) as u32;
                self.reply(request, self.engine.request(Request::StepInTargets { frame_id }), |r| match r {
                    Reply::StepInTargets(targets) => Some(json!({ "targets": targets.iter().map(|t| json!({ "id": t.id, "label": t.label })).collect::<Vec<_>>() })),
                    _ => None,
                });
                false
            }
            "pause" => {
                self.reply_before_events(request, || self.engine.request(Request::Pause), |_| None);
                false
            }
            "setVariable" => {
                let reference = args["variablesReference"].as_u64().unwrap_or(0) as u32;
                let name = args["name"].as_str().unwrap_or("").to_string();
                let value = args["value"].as_str().unwrap_or("").to_string();
                self.reply(request, self.engine.request(Request::SetVariable { reference, name, value }), |r| match r {
                    Reply::Evaluate(v) => {
                        let mut body = json!({ "value": v.value, "type": v.type_name, "variablesReference": v.reference });
                        self.memory_reference(&mut body, v);
                        Some(body)
                    }
                    _ => None,
                });
                false
            }
            "setExpression" => {
                let expression = args["expression"].as_str().unwrap_or("").to_string();
                let value = args["value"].as_str().unwrap_or("").to_string();
                let frame_id = args["frameId"].as_u64().map(|f| f as u32);
                self.reply(request, self.engine.request(Request::SetExpression { expression, value, frame_id }), |r| match r {
                    Reply::Evaluate(v) => {
                        let mut body = json!({ "value": v.value, "type": v.type_name, "variablesReference": v.reference });
                        self.memory_reference(&mut body, v);
                        // DAP's `SetExpressionResponse` carries a presentation hint (its
                        // `SetVariableResponse` does not): a read-back that threw says so.
                        if let Some(hint) = presentation_hint(v) {
                            body["presentationHint"] = hint;
                        }
                        Some(body)
                    }
                    _ => None,
                });
                false
            }
            "disconnect" | "terminate" => {
                // Absent, DAP's default is "terminate what was launched, detach from what
                // was attached"; the engine knows which this session was, so the default
                // here follows how it began.
                let terminate = args["terminateDebuggee"].as_bool().unwrap_or(!self.attached_by_pid.load(Ordering::Relaxed));
                if let Some(why) = request[HANGUP].as_str() {
                    eprintln!("hexdbg: the session ends without a disconnect ({why}); {}", if terminate { "the program it launched is terminated" } else { "the program it attached to is detached from and left running" });
                }
                if let Some(run) = self.plain.lock().unwrap().clone() {
                    // Run without the debugger: ended here, its exit reported by its waiter.
                    if terminate {
                        run.kill_and_wait(std::time::Duration::from_secs(5));
                    }
                }
                let _ = self.engine.request(Request::Disconnect { terminate });
                if command == "disconnect" {
                    self.end_watchdog(!terminate);
                }
                if request.get(HANGUP).is_none() {
                    self.writer.respond(request, None);
                }
                command == "disconnect"
            }
            "completions" => {
                let text = args["text"].as_str().unwrap_or("").to_string();
                let from_1 = self.columns_from_1.load(std::sync::atomic::Ordering::Relaxed);
                let column = args["column"].as_u64().unwrap_or(0) as usize + usize::from(!from_1);
                let frame_id = args["frameId"].as_u64().map(|f| f as u32);
                self.reply(request, self.engine.request(Request::Completions { frame_id, text, column }), |r| match r {
                    Reply::Completions(items) => Some(json!({ "targets": items.iter().map(|c| json!({
                        "label": c.label,
                        "type": c.kind,
                        "start": c.start as usize + usize::from(from_1),
                        "length": c.length,
                    })).collect::<Vec<_>>() })),
                    _ => None,
                });
                false
            }
            "gotoTargets" => {
                // `source.path`, `line` and the cursor's `column` when the client sends it
                // (VS Code always does); the engine narrows to the statement it falls in.
                let path = self.built_path(args["source"]["path"].as_str().unwrap_or(""));
                let line = args["line"].as_u64().unwrap_or(0) as u32;
                let column = args["column"].as_u64().map(|c| c as u32);
                self.reply(request, self.engine.request(Request::GotoTargets { path, line, column }), |r| match r {
                    Reply::GotoTargets(targets) => Some(json!({
                        "targets": targets.iter().map(|t| json!({
                            "id": t.id, "label": t.label, "line": t.line, "column": t.column, "endLine": t.end_line, "endColumn": t.end_column,
                        })).collect::<Vec<_>>()
                    })),
                    _ => None,
                });
                false
            }
            "modules" => {
                // `startModule` and `moduleCount` page the list; a count of 0 or none is
                // the rest of it.
                let start = args["startModule"].as_u64().unwrap_or(0) as usize;
                let count = args["moduleCount"].as_u64().unwrap_or(0) as usize;
                self.reply(request, self.engine.request(Request::Modules { start, count }), |r| match r {
                    Reply::Modules { modules, total } => Some(json!({ "modules": modules.iter().map(module_json).collect::<Vec<_>>(), "totalModules": total })),
                    _ => None,
                });
                false
            }
            "loadedSources" => {
                self.reply(request, self.engine.request(Request::LoadedSources), |r| match r {
                    Reply::Sources(sources) => Some(json!({ "sources": sources.iter().map(|s| self.source_json(&s.path, s.reference)).collect::<Vec<_>>() })),
                    _ => None,
                });
                false
            }
            "source" => {
                // The reference from `source` first, the deprecated top-level one after it;
                // with neither, the engine looks the path up among the embedded documents.
                let reference = args["source"]["sourceReference"].as_u64().filter(|&r| r > 0).or_else(|| args["sourceReference"].as_u64()).unwrap_or(0) as u32;
                let path = args["source"]["path"].as_str().map(|p| self.built_path(p));
                self.reply(request, self.engine.request(Request::Source { reference, path }), |r| match r {
                    Reply::Source(content) => Some(json!({ "content": content })),
                    _ => None,
                });
                false
            }
            "locations" => {
                // A `valueLocationReference` from this stop: where its code is.
                let reference = args["locationReference"].as_u64().unwrap_or(0) as u32;
                self.reply(request, self.engine.request(Request::Location { reference }), |r| match r {
                    Reply::Location(l) => {
                        let mut body = json!({ "source": self.source_json(&l.path, l.source_reference), "line": l.line, "column": self.client_column(l.column) });
                        if l.end_line > 0 {
                            body["endLine"] = json!(l.end_line);
                            body["endColumn"] = json!(self.client_column(l.end_column));
                        }
                        Some(body)
                    }
                    _ => None,
                });
                false
            }
            "restartFrame" => {
                // As `goto`: the response before the `stopped` (reason `restart`).
                let frame_id = args["frameId"].as_u64().unwrap_or(0) as u32;
                self.reply_before_events(request, || self.engine.request(Request::RestartFrame { frame_id }), |_| None);
                false
            }
            "goto" => {
                // The response goes out before the `stopped` (reason `goto`) the engine
                // emits, in the order the specification gives.
                let thread_id = args["threadId"].as_u64().unwrap_or(0) as u32;
                let target_id = args["targetId"].as_u64().unwrap_or(0) as u32;
                self.reply_before_events(request, || self.engine.request(Request::Goto { thread_id, target_id }), |_| None);
                false
            }
            "readMemory" => {
                let address = match parse_memory_reference(&args["memoryReference"]) {
                    Ok(a) => a,
                    Err(e) => {
                        self.writer.fail(request, &e);
                        return false;
                    }
                };
                let offset = args["offset"].as_i64().unwrap_or(0);
                let count = args["count"].as_u64().unwrap_or(0);
                self.reply(request, self.engine.request(Request::ReadMemory { address, offset, count }), |r| match r {
                    Reply::Memory(read) => Some(read_memory_json(read)),
                    _ => None,
                });
                false
            }
            "setInstructionBreakpoints" => {
                let mut requests = Vec::new();
                let mut references = Vec::new();
                for b in args["breakpoints"].as_array().map(Vec::as_slice).unwrap_or(&[]) {
                    let address = match parse_memory_reference(&b["instructionReference"]) {
                        Ok(a) => a.wrapping_add_signed(b["offset"].as_i64().unwrap_or(0)),
                        Err(e) => {
                            self.writer.fail(request, &e);
                            return false;
                        }
                    };
                    references.push(address);
                    requests.push(engine::InstructionBreakpoint {
                        address,
                        condition: b["condition"].as_str().filter(|c| !c.trim().is_empty()).map(str::to_string),
                        hit_condition: b["hitCondition"].as_str().filter(|c| !c.trim().is_empty()).map(str::to_string),
                    });
                }
                self.reply(request, self.engine.request(Request::SetInstructionBreakpoints(requests)), |r| match r {
                    Reply::Breakpoints(statuses) => Some(json!({
                        "breakpoints": statuses.iter().zip(&references).map(|(s, address)| {
                            let mut b = json!({ "id": s.id, "verified": s.verified, "instructionReference": memory_reference_text(*address) });
                            if let Some(m) = &s.message {
                                b["message"] = json!(m);
                            }
                            b
                        }).collect::<Vec<_>>()
                    })),
                    _ => None,
                });
                false
            }
            "disassemble" => {
                let address = match parse_memory_reference(&args["memoryReference"]) {
                    Ok(a) => a,
                    Err(e) => {
                        self.writer.fail(request, &e);
                        return false;
                    }
                };
                let offset = args["offset"].as_i64().unwrap_or(0);
                let instruction_offset = args["instructionOffset"].as_i64().unwrap_or(0);
                let count = args["instructionCount"].as_u64().unwrap_or(0) as usize;
                self.reply(request, self.engine.request(Request::Disassemble { address, offset, instruction_offset, count }), |r| match r {
                    Reply::Disassembly(rows) => Some(json!({ "instructions": rows.iter().map(|i| self.instruction_json(i)).collect::<Vec<_>>() })),
                    _ => None,
                });
                false
            }
            "writeMemory" => {
                // `enableWriteMemory: false` (question 2; on by default): the capability was
                // withdrawn at launch, and a client that sends one anyway is refused.
                if !self.preference(|p| p.write_memory) {
                    self.writer.fail(request, "writeMemory is turned off for this session (enableWriteMemory)");
                    return false;
                }
                let address = match parse_memory_reference(&args["memoryReference"]) {
                    Ok(a) => a,
                    Err(e) => {
                        self.writer.fail(request, &e);
                        return false;
                    }
                };
                let offset = args["offset"].as_i64().unwrap_or(0);
                let Some(data) = args["data"].as_str().and_then(base64_decode) else {
                    self.writer.fail(request, "writeMemory needs its data as base64");
                    return false;
                };
                // All or nothing whatever `allowPartial` says: a write is either inside
                // what may be written or refused whole, so there is no partial to offer.
                let result = self.engine.request(Request::WriteMemory { address, offset, data });
                let wrote = matches!(result, Ok(Reply::Written { bytes, .. }) if bytes > 0);
                self.reply(request, result, |r| match r {
                    Reply::Written { bytes, .. } => Some(json!({ "offset": 0, "bytesWritten": bytes })),
                    _ => None,
                });
                // The values shown may have changed; the client's own memory view knows,
                // its variables pane does not.
                if wrote && self.invalidated_event.load(Ordering::Relaxed) {
                    self.writer.event("invalidated", json!({ "areas": ["variables"] }));
                }
                false
            }
            "restart" => {
                // DAP's `restart` (`supportsRestartRequest`): the program again in this session
                // (`Controller::restart`). A launch session's new configuration is
                // `arguments.arguments`, else the one it launched with; an attach session
                // re-attaches to its process. A program in a terminal is restarted by the
                // client (stop, then start), as before this request: its launcher is the
                // terminal's, and this adapter cannot start another one there unasked.
                let previous = self.configuration.lock().unwrap().clone();
                let config = match &args["arguments"] {
                    Value::Object(_) => args["arguments"].clone(),
                    _ => previous.clone().unwrap_or(Value::Null),
                };
                if let Some(run) = self.plain.lock().unwrap().clone() {
                    // Run without the debugger: the program again, the same way.
                    let shaped = json!({ "arguments": config.clone() });
                    let cfg = match self.launch_config(&shaped) {
                        Ok(cfg) => cfg,
                        Err(e) => {
                            self.writer.fail(request, &e.unwrap_or_else(|| "the restart's configuration was refused".into()));
                            return false;
                        }
                    };
                    if let Err(e) = engine::program_argv(&cfg) {
                        self.writer.fail(request, &e.to_string());
                        return false;
                    }
                    run.silence();
                    run.kill_and_wait(std::time::Duration::from_secs(5));
                    *self.configuration.lock().unwrap() = Some(config);
                    self.writer.respond(request, None);
                    self.start_plain(&cfg);
                    return false;
                }
                let attached = self.attached_by_pid.load(Ordering::Relaxed);
                let launch = if attached {
                    None
                } else {
                    if matches!(config["console"].as_str(), Some("integratedTerminal" | "externalTerminal")) {
                        self.writer.fail(request, "a program running in a terminal is restarted by stopping and starting it again");
                        return false;
                    }
                    let shaped = json!({ "arguments": config.clone() });
                    match self.launch_config(&shaped) {
                        Ok(cfg) => Some(cfg),
                        Err(e) => {
                            self.writer.fail(request, &e.unwrap_or_else(|| "the restart's configuration was refused".into()));
                            return false;
                        }
                    }
                };
                *self.configuration.lock().unwrap() = Some(config);
                self.reply(request, self.engine.request(Request::Restart { launch }), |_| None);
                false
            }
            other => {
                self.writer.fail(request, &format!("unknown request {other}"));
                false
            }
        }
    }

    fn reply(&self, request: &Value, result: engine::Result<Reply>, body: impl FnOnce(&Reply) -> Option<Value>) {
        self.writer.send(Self::reply_message(request, result, body));
    }

    /// A resume-class request: the response goes out BEFORE any event the resume produces.
    /// DAP says so for next/stepIn/stepOut ("the debug adapter first sends the response and
    /// then a stopped event") and clients count on it. The engine answers as soon as the
    /// process is running, and a step that lands at once had its `stopped` written by the
    /// event thread ahead of this thread's response, under load, on linux-arm64 -- so the
    /// wire is held across the engine call. Safe because the engine never waits on the
    /// event thread: its event channel is unbounded.
    fn reply_before_events(&self, request: &Value, work: impl FnOnce() -> engine::Result<Reply>, body: impl FnOnce(&Reply) -> Option<Value>) {
        let mut out = self.writer.out.lock().unwrap();
        let msg = Self::reply_message(request, work(), body);
        self.writer.write_locked(&mut **out, msg);
    }

    fn reply_message(request: &Value, result: engine::Result<Reply>, body: impl FnOnce(&Reply) -> Option<Value>) -> Value {
        match result {
            Ok(reply) => Writer::response(request, body(&reply)),
            Err(Error::Synthetic { value, .. }) => Writer::failure(request, &value),
            Err(e) => Writer::failure(request, &e.to_string()),
        }
    }

    fn forward(&self, ev: DebugEvent) {
        match ev {
            DebugEvent::Stopped { reason, thread_id } => {
                let (name, ids, description) = match reason {
                    StopReason::Entry => ("entry", vec![], None),
                    StopReason::Breakpoint(ids) => ("breakpoint", ids, None),
                    StopReason::InstructionBreakpoint(ids) => ("instruction breakpoint", ids, None),
                    StopReason::Step => ("step", vec![], None),
                    StopReason::Pause => ("pause", vec![], None),
                    StopReason::Goto => ("goto", vec![], None),
                    StopReason::Restart => ("restart", vec![], None),
                    StopReason::Exception { description } => ("exception", vec![], Some(description)),
                };
                let mut body = json!({ "reason": name, "threadId": thread_id, "allThreadsStopped": true });
                if !ids.is_empty() {
                    body["hitBreakpointIds"] = json!(ids);
                }
                if let Some(d) = description {
                    body["description"] = json!(d.clone());
                    body["text"] = json!(d);
                }
                self.writer.event("stopped", body);
            }
            DebugEvent::Continued { thread_id } => self.writer.event("continued", json!({ "threadId": thread_id, "allThreadsContinued": true })),
            DebugEvent::Exited { code } => self.writer.event("exited", json!({ "exitCode": code })),
            DebugEvent::Terminated => self.writer.event("terminated", json!({})),
            DebugEvent::Output(chunk) => self.writer.event("output", json!({ "category": if chunk.stderr { "stderr" } else { "stdout" }, "output": chunk.text })),
            DebugEvent::Log { text, source, line } => {
                // A logpoint: the debugger's own line in the console, with where it was
                // written from, which is what the specification lets an `output` carry.
                let mut body = json!({ "category": "console", "output": text });
                if let Some(path) = source {
                    body["source"] = self.source_json(&path, None);
                }
                if let Some(line) = line {
                    body["line"] = json!(line);
                }
                self.writer.event("output", body);
            }
            DebugEvent::ThreadStarted(id) => self.writer.event("thread", json!({ "reason": "started", "threadId": id })),
            DebugEvent::ThreadExited(id) => self.writer.event("thread", json!({ "reason": "exited", "threadId": id })),
            DebugEvent::Breakpoint(s) => {
                self.writer.event("breakpoint", json!({ "reason": "changed", "breakpoint": self.breakpoint_json(&s) }));
            }
            DebugEvent::Module(m) => {
                if self.preference(|p| p.log_module_load) {
                    let place = m.path.clone().unwrap_or_else(|| m.name.clone());
                    let symbols = if m.symbols { "Symbols loaded." } else { "Symbols not found." };
                    self.writer.event("output", json!({ "category": "console", "output": format!("Loaded '{place}'. {symbols}\n") }));
                }
                self.writer.event("module", json!({ "reason": "new", "module": module_json(&m) }))
            }
            DebugEvent::ExceptionThrown { text } => {
                if self.preference(|p| p.log_exceptions) {
                    self.writer.event("output", json!({ "category": "console", "output": format!("{text}\n") }));
                }
            }
            // vsdbg's Debug Console line for a condition that failed to execute
            // (vscode-csharp#2683), when `logging.failedBreakpointConditions` asks: the same
            // sentence the breakpoint already says, which is the only place by default
            // (decision (a), 2026-10-31).
            DebugEvent::ConditionFailed { text, .. } => {
                if self.preference(|p| p.log_failed_conditions) {
                    self.writer.event("output", json!({ "category": "console", "output": format!("{text}\n") }));
                }
            }
            // Taken by the events thread before `forward` (`open_child_session`).
            DebugEvent::ChildProcess(child) => child.abandon(),
            // DAP's `process`: the pid a client can end the program by if this adapter
            // dies first, and, for a program this session launched, its watchdog.
            DebugEvent::Process { pid, launched } => {
                let configuration = self.configuration.lock().unwrap().clone().unwrap_or(Value::Null);
                let name = match (launched, configuration["program"].as_str(), configuration["processName"].as_str()) {
                    (true, Some(program), _) => program.to_string(),
                    (false, _, Some(name)) => name.to_string(),
                    _ => format!("process {pid}"),
                };
                self.writer.event("process", json!({ "name": name, "systemProcessId": pid, "isLocalProcess": true, "startMethod": if launched { "launch" } else { "attach" } }));
                if launched {
                    self.arm_watchdog(pid);
                }
            }
            DebugEvent::ModuleRemoved(m) => self.writer.event("module", json!({ "reason": "removed", "module": { "id": m.id, "name": m.name } })),
            DebugEvent::LoadedSource(source) => {
                if let Some(r) = source.reference {
                    self.references.lock().unwrap().insert(path_key(&source.path), r);
                }
                self.writer.event("loadedSource", json!({ "reason": "new", "source": self.source_json(&source.path, source.reference) }));
            }
        }
    }
}

impl Adapter {
    /// A watchdog for the program this session just launched (`watchdog.rs`), in place of the
    /// last one's: a `restart` ended that program, so its watchdog is told nothing and goes
    /// once the program has. Without one -- Windows, or a start that failed -- a killed adapter
    /// leaves its program as before, and the console says so once.
    fn arm_watchdog(&self, pid: u32) {
        self.end_watchdog(false);
        let started = engine::lifeline::process_identity(pid).ok_or_else(|| "this system does not say when a process started".to_string()).and_then(|identity| {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            // Nothing of the debuggee's transport reaches the watchdog: it would hold the
            // FIFOs open past this process.
            engine::lifeline::inherit_only_stdio();
            std::process::Command::new(exe)
                .args(["--watchdog", &pid.to_string(), &identity.to_string()])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::inherit())
                .spawn()
                .map_err(|e| e.to_string())
        });
        match started {
            Ok(child) => *self.watchdog.lock().unwrap() = Some(child),
            Err(why) => self.writer.event("output", json!({ "category": "console", "output": format!("hexdbg: no watchdog for process {pid} ({why}); if this debugger is killed outright, the program is left as it is.\n") })),
        }
    }

    /// The session is over: the watchdog is told to leave the program running (`release`),
    /// or its stdin is closed with nothing said, which ends the program if it is somehow
    /// still there. Reaped either way.
    fn end_watchdog(&self, release: bool) {
        let Some(mut child) = self.watchdog.lock().unwrap().take() else { return };
        if let Some(mut stdin) = child.stdin.take() {
            if release {
                let _ = stdin.write_all(crate::watchdog::RELEASE);
            }
        }
        let _ = child.wait();
    }

    fn variable_json(&self, v: &engine::Variable) -> Value {
        let mut out = variable_json(v);
        self.memory_reference(&mut out, v);
        out
    }

    /// DAP's `EvaluateResponse` body: a variable's fields under `evaluate`'s names
    /// (`result` for `value`), by the same rules -- `namedVariables` and `indexedVariables`
    /// only when there are some (the specification's type is a number, and `null` is not
    /// one), the presentation hint, the memory reference.
    fn evaluate_json(&self, v: &engine::Variable) -> Value {
        let mut body = json!({ "result": v.value, "type": v.type_name, "variablesReference": v.reference });
        if let Some(n) = v.named {
            body["namedVariables"] = json!(n);
        }
        if let Some(n) = v.indexed {
            body["indexedVariables"] = json!(n);
        }
        if let Some(hint) = presentation_hint(v) {
            body["presentationHint"] = hint;
        }
        self.memory_reference(&mut body, v);
        body
    }

    /// DAP's `DisassembledInstruction`: an undecodable row is `??` with `presentationHint`
    /// `invalid`, and carries its address only. The address is spelled as every address
    /// this adapter sends is ([`memory_reference_text`]).
    fn instruction_json(&self, i: &engine::Instruction) -> Value {
        let mut row = json!({ "address": memory_reference_text(i.address), "instruction": i.text });
        if !i.bytes.is_empty() {
            row["instructionBytes"] = json!(i.bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" "));
        }
        if let Some(symbol) = &i.symbol {
            row["symbol"] = json!(symbol);
        }
        if i.invalid {
            row["presentationHint"] = json!("invalid");
        }
        if i.line > 0 {
            if let Some(path) = &i.source {
                row["location"] = self.source_json(path, i.source_reference);
            }
            row["line"] = json!(i.line);
            row["column"] = json!(i.column);
            row["endLine"] = json!(i.end_line);
            row["endColumn"] = json!(i.end_column);
        }
        row
    }

    /// `memoryReference` on a variable, an evaluation or a set: where the value's bytes are,
    /// for a client that said it understands one.
    fn memory_reference(&self, body: &mut Value, v: &engine::Variable) {
        if let Some(address) = v.memory_reference.filter(|_| self.memory_references.load(Ordering::Relaxed)) {
            body["memoryReference"] = json!(memory_reference_text(address));
        }
        // A delegate's target method (`locations.rs`): VS Code links the value to it.
        if let Some(location) = v.value_location {
            body["valueLocationReference"] = json!(location);
        }
    }
}

/// Every address this adapter sends, in one spelling: lowercase hex, `0x`-prefixed, no
/// leading zeros -- a value's `memoryReference`, a frame's `instructionPointerReference`, a
/// `readMemory` response's `address`, a disassembled row's `address`, an instruction
/// breakpoint's `instructionReference`, a module's `addressRange`. DAP reads an address as
/// hex when it is `0x`-prefixed, so the spelling is the protocol's; one spelling per number
/// is ours, so that a client comparing two of them as strings finds the same instruction.
/// VS Code 1.138 compares them as numbers (`BigInt`, its disassembly view) and did not
/// always; a client that does not is not wrong. The width is not padded, because a padded
/// width says how wide the target's pointers are, and that is the client's column to lay
/// out (until 2026-12-20 `disassemble` alone padded to 16 digits).
fn memory_reference_text(address: u64) -> String {
    format!("0x{address:x}")
}

/// A `memoryReference` back to an address: one this adapter handed out (`0x` and hex), or a
/// decimal address, as DAP reads a response's `address`.
fn parse_memory_reference(v: &Value) -> Result<u64, String> {
    let text = v.as_str().map(str::trim).unwrap_or("");
    let parsed = match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => text.parse().ok(),
    };
    parsed.ok_or_else(|| format!("memoryReference '{text}' is not an address; this adapter's are 0x and hex digits"))
}

/// DAP's `ReadMemoryResponse` body: `data` only when a byte was read.
fn read_memory_json(read: &MemoryRead) -> Value {
    let mut body = json!({ "address": memory_reference_text(read.address) });
    if !read.data.is_empty() {
        body["data"] = json!(base64_encode(&read.data));
    }
    if read.unreadable > 0 {
        body["unreadableBytes"] = json!(read.unreadable);
    }
    body
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, &b)| n | (u32::from(b) << (16 - 8 * i)));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(BASE64[(n >> (18 - 6 * i) & 0x3F) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Standard base64, padded or not; `None` for anything else.
fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let text = text.trim_end_matches('=');
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut n = 0u32;
    let mut bits = 0;
    for c in text.bytes() {
        let v = BASE64.iter().position(|&b| b == c)? as u32;
        n = (n << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((n >> bits) as u8);
            n &= (1 << bits) - 1;
        }
    }
    // Leftover bits must be padding zeros, and a single leftover character is no byte.
    (n == 0 && bits < 6).then_some(out)
}

fn variable_json(v: &engine::Variable) -> Value {
    let mut out = json!({
        "name": v.name,
        "value": v.value,
        "type": v.type_name,
        "variablesReference": v.reference,
    });
    if let Some(n) = v.named {
        out["namedVariables"] = json!(n);
    }
    if let Some(n) = v.indexed {
        out["indexedVariables"] = json!(n);
    }
    if let Some(hint) = presentation_hint(v) {
        out["presentationHint"] = hint;
    }
    // VS Code's "Add to Watch" and "Copy as Expression" (`engine::Variable::evaluate_name`).
    if let Some(expression) = &v.evaluate_name {
        out["evaluateName"] = json!(expression);
    }
    out
}

/// DAP's `VariablePresentationHint` for a value, where it needs one.
///
/// `lazy`: the value needs program code run to be read and the setting is `onRequest`; a
/// client shows an affordance, and its `variables` request on the reference is the request.
///
/// `attributes: ["failedEvaluation"]`: the evaluation ran and threw (`EVALUATOR.md` section 8
/// question 4) -- vsdbg's answer for a throw, measured for netcoredbg#239, and sharpdbg's.
/// The response is `success: true`, because the throw is the answer; a refusal is
/// `success: false` and never reaches here. Chosen by the engine's typed outcome
/// (`Variable::thrown`), never by reading the result's text.
fn presentation_hint(v: &engine::Variable) -> Option<Value> {
    if v.thrown.is_some() {
        return Some(json!({ "attributes": ["failedEvaluation"] }));
    }
    v.lazy.then(|| json!({ "lazy": true }))
}

/// A request wrapped in the client's `format` (DAP `ValueFormat`), where it asked for hex.
fn formatted(args: &Value, request: Request) -> Request {
    if args["format"]["hex"].as_bool() == Some(true) {
        Request::Formatted { hex: true, request: Box::new(request) }
    } else {
        request
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trips_every_length_and_refuses_what_is_not_base64() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(&[1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0]), "AQAAAAIAAAADAAAA");
        for len in 0..40usize {
            let bytes: Vec<u8> = (0..len).map(|i| (i * 37 + 5) as u8).collect();
            assert_eq!(base64_decode(&base64_encode(&bytes)).unwrap(), bytes);
        }
        assert_eq!(base64_decode("Zm8").unwrap(), b"fo");
        assert!(base64_decode("Z").is_none());
        assert!(base64_decode("Zm9v!").is_none());
    }

    #[test]
    fn a_memory_reference_reads_back_as_the_address() {
        assert_eq!(memory_reference_text(0x7f12_3456_7890), "0x7f1234567890");
        assert_eq!(parse_memory_reference(&json!("0x7f1234567890")).unwrap(), 0x7f12_3456_7890);
        assert_eq!(parse_memory_reference(&json!("4096")).unwrap(), 4096);
        assert!(parse_memory_reference(&json!("main")).is_err());
        assert!(parse_memory_reference(&json!(null)).is_err());
        let body = read_memory_json(&MemoryRead { address: 16, data: vec![], unreadable: 8 });
        assert_eq!(body, json!({ "address": "0x10", "unreadableBytes": 8 }));
    }
}
