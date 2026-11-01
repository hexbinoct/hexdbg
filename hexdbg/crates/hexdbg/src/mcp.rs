//! `hexdbg mcp`: the agent surface's front door (`ROADMAP.md` section 5, Phase 4),
//! **experimental** -- the tool names, their arguments and the text they answer are all
//! open to change (`DESIGN.md` section 11 lists the questions).
//!
//! A Model Context Protocol server over stdio, revision 2025-11-25 (the latest the current
//! SDKs negotiate; older revisions a client asks for are accepted, since nothing used here
//! differs between them): newline-delimited JSON-RPC 2.0, `initialize` /
//! `notifications/initialized`, `ping`, `tools/list`, `tools/call`, and
//! `notifications/cancelled`. Only the `tools` capability is offered.
//!
//! The tools drive one debugging session through the same [`Engine`] the DAP front door
//! does, and the two the agent surface exists for -- `snapshot` and `trace` -- are the
//! engine's own requests (`engine::agent`): nothing here reads or renders a value.
//!
//! Three threads, as the DAP door has: the reader answers `ping` and cancellations itself
//! and queues the rest; a worker answers the queue in order; an event thread per session
//! records what the engine says (stops, the exit, the program's output) for the tools that
//! wait on it. stdout carries protocol messages only -- through a duplicate of the handle,
//! as `dap::protocol_handles` explains, and the debuggee's output is relayed by the engine,
//! never inherited -- and diagnostics go to stderr, which the transport allows.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use engine::agent::{self, TraceSpec};
use engine::{DebugEvent, Engine, EvalContext, FuncEvalOverrides, LaunchConfig, LineBreakpoint, Reply, Request, StopReason};
use serde_json::{json, Value};

/// The revision this server implements, and the older ones it answers in kind.
const LATEST: &str = "2025-11-25";
const SUPPORTED: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// How long a tool that runs the program waits for it to stop, when the call does not say.
const DEFAULT_WAIT_MS: u64 = 30_000;
/// The program's own output a tool answer carries, at most: the tail of what it wrote since
/// the last answer.
const OUTPUT_TAIL: usize = 2_000;

const INSTRUCTIONS: &str = "hexdbg debugs .NET programs (experimental agent surface). Typical use: launch a program's \
built .dll (it stops at entry by default), set_breakpoint, continue to a stop, then snapshot to read the frames and \
their variables in one call, or evaluate an expression. trace collects a table of expressions at every hit of a line \
without stopping -- printf-debugging with no source edit. Values are rendered by the debugger's own presentation \
(DebuggerDisplay, collection views); a value shown as [lazy] needs code run in the program, which evaluate does when \
the func-eval setting allows it. Refusals are in the debugger's words: a value it could not read is never guessed.";

// ------------------------------------------------------------------ wire

struct Out {
    out: Mutex<File>,
    /// Requests a `notifications/cancelled` reached before they were answered: no response
    /// goes out for them, as the specification asks.
    cancelled: Mutex<HashSet<String>>,
}

impl Out {
    fn send(&self, msg: &Value) {
        let mut line = msg.to_string();
        line.push('\n');
        let mut out = self.out.lock().unwrap();
        let _ = out.write_all(line.as_bytes());
        let _ = out.flush();
    }

    fn result(&self, id: &Value, result: Value) {
        if self.cancelled.lock().unwrap().remove(&id.to_string()) {
            return;
        }
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }

    fn error(&self, id: &Value, code: i64, message: &str) {
        if self.cancelled.lock().unwrap().remove(&id.to_string()) {
            return;
        }
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }));
    }
}

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

// ------------------------------------------------------------------ what the engine said

/// What the event thread has seen of the current session.
#[derive(Default)]
struct View {
    /// Bumped by every stop, exit and termination: what a waiting tool watches.
    epoch: u64,
    stop: Option<(StopReason, u32)>,
    exited: Option<i32>,
    terminated: bool,
    /// The program's output and the debugger's log lines since the last answer took them.
    output: String,
}

#[derive(Default)]
struct Shared {
    view: Mutex<View>,
    changed: Condvar,
}

fn watch(events: Receiver<DebugEvent>, shared: Arc<Shared>) {
    while let Ok(ev) = events.recv() {
        let mut v = shared.view.lock().unwrap();
        match ev {
            DebugEvent::Stopped { reason, thread_id } => {
                v.stop = Some((reason, thread_id));
                v.epoch += 1;
            }
            DebugEvent::Continued { .. } => v.stop = None,
            DebugEvent::Exited { code } => {
                v.exited = Some(code);
                v.stop = None;
                v.epoch += 1;
            }
            DebugEvent::Terminated => {
                v.terminated = true;
                v.stop = None;
                v.epoch += 1;
            }
            DebugEvent::Output(chunk) => v.output.push_str(&chunk.text),
            DebugEvent::Log { text, .. } => v.output.push_str(&text),
            _ => continue,
        }
        // A program that writes without end must not grow this without end.
        if v.output.len() > 64 * OUTPUT_TAIL {
            let cut = v.output.len() - 32 * OUTPUT_TAIL;
            let cut = (cut..v.output.len()).find(|&i| v.output.is_char_boundary(i)).unwrap_or(v.output.len());
            v.output.drain(..cut);
        }
        drop(v);
        shared.changed.notify_all();
    }
}

// ------------------------------------------------------------------ the tools

/// The refusal for an argument `name`'s schema does not list, naming the ones it does;
/// `None` when every argument is the tool's (or the tool is unknown: `call` says so).
fn unknown_argument(name: &str, args: &Value) -> Option<String> {
    let tools = tools();
    let schema = tools.as_array()?.iter().find(|t| t["name"] == name)?["inputSchema"].clone();
    let known: Vec<&str> = schema["properties"].as_object().map(|p| p.keys().map(String::as_str).collect()).unwrap_or_default();
    let extra: Vec<&String> = args.as_object()?.keys().filter(|k| !known.contains(&k.as_str())).collect();
    if extra.is_empty() {
        return None;
    }
    let takes = if known.is_empty() { "no arguments".to_string() } else { known.join(", ") };
    Some(format!("{name} does not take {}; it takes {takes}", extra.iter().map(|k| format!("'{k}'")).collect::<Vec<_>>().join(", ")))
}

fn tools() -> Value {
    let wait = json!({ "type": "integer", "minimum": 1, "description": "How long to wait for the program to stop, in milliseconds (default 30000); it is paused when the time passes." });
    json!([
        {
            "name": "launch",
            "title": "Launch a .NET program",
            "description": "Start debugging a built .NET program (its .dll) and wait until it stops or exits. Stops at its entry point by default, so breakpoints can be set before it runs on. One program at a time.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "program": { "type": "string", "description": "Path to the program's built .dll." },
                    "args": { "type": "array", "items": { "type": "string" }, "description": "Command-line arguments." },
                    "cwd": { "type": "string", "description": "Working directory (default: the .dll's directory)." },
                    "env": { "type": "object", "additionalProperties": { "type": "string" }, "description": "Environment variables to add." },
                    "stopAtEntry": { "type": "boolean", "description": "Stop at the entry point (default true)." },
                    "justMyCode": { "type": "boolean", "description": "Stop and step only in the program's own code (default true)." },
                    "funcEval": { "type": "string", "enum": ["never", "onRequest", "always"], "description": "When the debugger may run code in the program to show a value (default: the user's setting, else onRequest)." },
                    "timeoutMs": wait
                },
                "required": ["program"],
                "additionalProperties": false
            }
        },
        {
            "name": "set_breakpoint",
            "title": "Set a breakpoint",
            "description": "Add a breakpoint on a source line, optionally with a condition (a C# expression) or a hit condition (N, >= N, % N). Says the line it bound to, or why it did not bind.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "file": { "type": "string", "description": "Source file path." },
                    "line": { "type": "integer", "minimum": 1 },
                    "condition": { "type": "string" },
                    "hitCondition": { "type": "string" }
                },
                "required": ["file", "line"],
                "additionalProperties": false
            }
        },
        {
            "name": "continue",
            "title": "Continue to the next stop",
            "description": "Resume the stopped program and wait until it stops again (a breakpoint, an exception) or exits; says where.",
            "inputSchema": { "type": "object", "properties": { "timeoutMs": wait }, "additionalProperties": false }
        },
        {
            "name": "snapshot",
            "title": "Snapshot the stopped program",
            "description": "The top frames of a thread with their local variables expanded to a depth, as text cut to a character budget, in one call. Lines are `name: Type = value`; [+] marks a value with members not shown (raise depth), [lazy] one that needs code run in the program (use evaluate).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "threadId": { "type": "integer", "description": "Default: the thread that stopped." },
                    "frames": { "type": "integer", "minimum": 1, "description": "Frames from the top (default 3)." },
                    "depth": { "type": "integer", "minimum": 0, "description": "Levels of members below each local (default 1)." },
                    "budget": { "type": "integer", "minimum": agent::MIN_SNAPSHOT_BUDGET, "description": "Characters, at most (default 8000)." }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "evaluate",
            "title": "Evaluate an expression",
            "description": "Evaluate a C# expression in a frame of the stopped program. Calls into the program are made when the func-eval setting allows an explicit request to (onRequest, always).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "expression": { "type": "string" },
                    "threadId": { "type": "integer", "description": "Default: the thread that stopped." },
                    "frameIndex": { "type": "integer", "minimum": 0, "description": "0 is the top frame (default)." }
                },
                "required": ["expression"],
                "additionalProperties": false
            }
        },
        {
            "name": "trace",
            "title": "Trace a line",
            "description": "Run the program over a source line, evaluating expressions at every hit without stopping, and answer a table: one row per hit (hit, thread, each expression's value or <error: why>). Ends when maxHits rows are collected (the program is then stopped at the last hit), when the program exits or stops elsewhere, or at the timeout.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "file": { "type": "string", "description": "Source file path." },
                    "line": { "type": "integer", "minimum": 1 },
                    "expressions": { "type": "array", "items": { "type": "string" }, "description": "C# expressions evaluated at each hit, in the hitting thread's top frame." },
                    "maxHits": { "type": "integer", "minimum": 1, "maximum": agent::MAX_TRACE_HITS, "description": "Rows to collect (default 100)." },
                    "condition": { "type": "string", "description": "A C# condition; a hit it does not hold for is no row." },
                    "timeoutMs": wait
                },
                "required": ["file", "line", "expressions"],
                "additionalProperties": false
            }
        },
        {
            "name": "terminate",
            "title": "End the debugging session",
            "description": "Terminate the program and end the session.",
            "inputSchema": { "type": "object", "additionalProperties": false }
        }
    ])
}

/// A tool's failure: an execution error the model can act on (`isError`), or a call that
/// does not fit the tool at all (a JSON-RPC error).
enum Failure {
    Tool(String),
    Params(String),
}

impl From<engine::Error> for Failure {
    fn from(e: engine::Error) -> Self {
        Failure::Tool(e.to_string())
    }
}

type Answer = std::result::Result<String, Failure>;

struct Session {
    shared: Arc<Shared>,
    engine: Option<Arc<Engine>>,
    /// The breakpoints set, by file, as `setBreakpoints` takes them: the whole file's list.
    breakpoints: HashMap<String, Vec<LineBreakpoint>>,
    /// The engine the reader cancels through, while a call runs.
    running: Arc<Mutex<Option<(String, u64, Arc<Engine>)>>>,
    ticket: AtomicU64,
}

fn arg_str(args: &Value, name: &str) -> std::result::Result<Option<String>, Failure> {
    match &args[name] {
        Value::Null => Ok(None),
        Value::String(s) => Ok(Some(s.clone())),
        other => Err(Failure::Params(format!("'{name}' must be a string, not {other}"))),
    }
}

fn arg_u64(args: &Value, name: &str) -> std::result::Result<Option<u64>, Failure> {
    match &args[name] {
        Value::Null => Ok(None),
        v => v.as_u64().map(Some).ok_or_else(|| Failure::Params(format!("'{name}' must be a whole number, not {v}"))),
    }
}

fn arg_bool(args: &Value, name: &str) -> std::result::Result<Option<bool>, Failure> {
    match &args[name] {
        Value::Null => Ok(None),
        v => v.as_bool().map(Some).ok_or_else(|| Failure::Params(format!("'{name}' must be true or false, not {v}"))),
    }
}

fn required<T>(value: Option<T>, name: &str) -> std::result::Result<T, Failure> {
    value.ok_or_else(|| Failure::Params(format!("'{name}' is required")))
}

fn reason_text(reason: &StopReason) -> String {
    match reason {
        StopReason::Entry => "entry".into(),
        StopReason::Breakpoint(_) => "breakpoint".into(),
        StopReason::Step => "step".into(),
        StopReason::Pause => "pause".into(),
        StopReason::Goto => "goto".into(),
        StopReason::Restart => "restart".into(),
        StopReason::InstructionBreakpoint(_) => "instruction breakpoint".into(),
        StopReason::Exception { description } => format!("exception: {description}"),
    }
}

impl Session {
    fn engine(&self) -> std::result::Result<Arc<Engine>, Failure> {
        self.engine.clone().ok_or_else(|| Failure::Tool("no program is being debugged: launch one first".into()))
    }

    fn call(&mut self, name: &str, args: &Value) -> Answer {
        match name {
            "launch" => self.launch(args),
            "set_breakpoint" => self.set_breakpoint(args),
            "continue" => {
                let engine = self.engine()?;
                let wait = Duration::from_millis(arg_u64(args, "timeoutMs")?.unwrap_or(DEFAULT_WAIT_MS));
                let epoch = self.shared.view.lock().unwrap().epoch;
                engine.request(Request::Continue)?;
                self.wait_and_describe(&engine, epoch, wait)
            }
            "snapshot" => {
                let engine = self.engine()?;
                let thread_id = arg_u64(args, "threadId")?.map(|t| t as u32);
                let frames = arg_u64(args, "frames")?.map_or(agent::DEFAULT_SNAPSHOT_FRAMES, |n| n as usize);
                let depth = arg_u64(args, "depth")?.map_or(agent::DEFAULT_SNAPSHOT_DEPTH, |n| n as usize);
                let budget = arg_u64(args, "budget")?.map_or(agent::DEFAULT_SNAPSHOT_BUDGET, |n| n as usize);
                match engine.request(Request::Snapshot { thread_id, frames, depth, budget })? {
                    Reply::Snapshot(text) => Ok(text),
                    other => Err(Failure::Tool(format!("unexpected answer {other:?}"))),
                }
            }
            "evaluate" => self.evaluate(args),
            "trace" => self.trace(args),
            "terminate" => {
                let Some(engine) = self.engine.take() else { return Ok("no program was being debugged".into()) };
                let _ = engine.request(Request::Disconnect { terminate: true });
                let deadline = Instant::now() + Duration::from_secs(10);
                let mut v = self.shared.view.lock().unwrap();
                while !v.terminated && v.exited.is_none() {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        break;
                    }
                    v = self.shared.changed.wait_timeout(v, left).unwrap().0;
                }
                drop(v);
                self.breakpoints.clear();
                Ok(format!("terminated{}", self.output_tail()))
            }
            other => Err(Failure::Params(format!("Unknown tool: {other}"))),
        }
    }

    fn launch(&mut self, args: &Value) -> Answer {
        if self.engine.is_some() {
            let v = self.shared.view.lock().unwrap();
            if v.exited.is_none() && !v.terminated {
                return Err(Failure::Tool("a program is already being debugged: terminate it first".into()));
            }
        }
        let program = PathBuf::from(required(arg_str(args, "program")?, "program")?);
        let cwd = arg_str(args, "cwd")?.map(PathBuf::from).or_else(|| program.parent().map(|p| p.to_path_buf()));
        let program_args = match &args["args"] {
            Value::Null => Vec::new(),
            Value::Array(a) => a.iter().map(|v| v.as_str().map(str::to_string).ok_or_else(|| Failure::Params("'args' must be strings".into()))).collect::<std::result::Result<_, _>>()?,
            other => return Err(Failure::Params(format!("'args' must be an array of strings, not {other}"))),
        };
        let env = match &args["env"] {
            Value::Null => Vec::new(),
            Value::Object(o) => o.iter().map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())).ok_or_else(|| Failure::Params(format!("env '{k}' must be a string")))).collect::<std::result::Result<_, _>>()?,
            other => return Err(Failure::Params(format!("'env' must be an object, not {other}"))),
        };
        let cfg = LaunchConfig {
            program,
            args: program_args,
            cwd,
            env,
            stop_at_entry: arg_bool(args, "stopAtEntry")?.unwrap_or(true),
            just_my_code: arg_bool(args, "justMyCode")?.unwrap_or(true),
            step_filtering: true,
            func_eval: FuncEvalOverrides { mode: arg_str(args, "funcEval")?, timeout_ms: None },
        };
        let wait = Duration::from_millis(arg_u64(args, "timeoutMs")?.unwrap_or(DEFAULT_WAIT_MS));
        // A fresh engine for each program: the last one's session is over.
        self.engine = None;
        *self.shared.view.lock().unwrap() = View::default();
        let (engine, events) = Engine::start()?;
        let shared = self.shared.clone();
        std::thread::Builder::new().name("hexdbg-mcp-events".into()).spawn(move || watch(events, shared)).map_err(|e| Failure::Tool(e.to_string()))?;
        let engine = Arc::new(engine);
        self.engine = Some(engine.clone());
        self.breakpoints.clear();
        // The settings file's preferences, as a DAP session's with nothing in its
        // configuration (CONFIGURATION.md, "The settings file").
        engine.request(Request::Preferences(engine::Preferences::for_session(&Value::Null)?))?;
        engine.request(Request::Launch(cfg))?;
        engine.request(Request::ConfigurationDone)?;
        let mode = match engine.request(Request::FuncEvalSettings)? {
            Reply::FuncEvalSettings(s) => format!(" (funcEval {})", s.mode.as_str()),
            _ => String::new(),
        };
        let described = self.wait_and_describe(&engine, 0, wait)?;
        Ok(format!("launched{mode}; {described}"))
    }

    fn set_breakpoint(&mut self, args: &Value) -> Answer {
        let engine = self.engine()?;
        let file = required(arg_str(args, "file")?, "file")?;
        let line = required(arg_u64(args, "line")?, "line")? as u32;
        let wanted = LineBreakpoint { line, column: None, condition: arg_str(args, "condition")?, hit_condition: arg_str(args, "hitCondition")?, log_message: None };
        let list = self.breakpoints.entry(file.clone()).or_default();
        list.retain(|b| b.line != line);
        list.push(wanted);
        let breakpoints = list.clone();
        let Reply::Breakpoints(statuses) = engine.request(Request::SetBreakpoints { path: file.clone(), breakpoints })? else {
            return Err(Failure::Tool("unexpected answer to setBreakpoints".into()));
        };
        let status = statuses.last().ok_or_else(|| Failure::Tool("no breakpoint status".into()))?;
        let mut text = if status.verified { format!("breakpoint {} at {}:{}", status.id, status.source.as_deref().unwrap_or(&file), status.line.unwrap_or(line)) } else { format!("breakpoint {} at {file}:{line} is not bound", status.id) };
        if let Some(message) = &status.message {
            text.push_str(": ");
            text.push_str(message);
        }
        Ok(text)
    }

    fn evaluate(&mut self, args: &Value) -> Answer {
        let engine = self.engine()?;
        let expression = required(arg_str(args, "expression")?, "expression")?;
        let frame_id = match (arg_u64(args, "threadId")?, arg_u64(args, "frameIndex")?) {
            (None, None | Some(0)) => None,
            (thread, index) => {
                let thread_id = match thread {
                    Some(t) => t as u32,
                    None => self.shared.view.lock().unwrap().stop.as_ref().map(|(_, t)| *t).ok_or_else(|| Failure::Tool("the program is not stopped".into()))?,
                };
                let index = index.unwrap_or(0) as usize;
                let Reply::StackTrace { frames, total } = engine.request(Request::StackTrace { thread_id, start: index, levels: 1 })? else {
                    return Err(Failure::Tool("unexpected answer to stackTrace".into()));
                };
                Some(frames.first().ok_or_else(|| Failure::Tool(format!("thread {thread_id} has {total} frames; there is no frame {index}")))?.id)
            }
        };
        // The agent asked for this value by name: an explicit request, as the Debug
        // Console's is, so `onRequest` may run the calls it needs.
        match engine.request(Request::Evaluate { expression, frame_id, context: EvalContext::Repl })? {
            Reply::Evaluate(v) => Ok(agent::variable_line(0, &v.name, &v.type_name, &v.value, v.reference != 0, v.lazy)),
            other => Err(Failure::Tool(format!("unexpected answer {other:?}"))),
        }
    }

    fn trace(&mut self, args: &Value) -> Answer {
        let engine = self.engine()?;
        let expressions = match &args["expressions"] {
            Value::Array(a) => a.iter().map(|v| v.as_str().map(str::to_string).ok_or_else(|| Failure::Params("'expressions' must be strings".into()))).collect::<std::result::Result<Vec<_>, _>>()?,
            Value::Null => return Err(Failure::Params("'expressions' is required".into())),
            other => return Err(Failure::Params(format!("'expressions' must be an array of strings, not {other}"))),
        };
        let spec = TraceSpec {
            path: required(arg_str(args, "file")?, "file")?,
            line: required(arg_u64(args, "line")?, "line")? as u32,
            expressions,
            max_hits: arg_u64(args, "maxHits")?.map_or(agent::DEFAULT_TRACE_MAX_HITS, |n| n as usize),
            condition: arg_str(args, "condition")?,
            timeout: arg_u64(args, "timeoutMs")?.map_or(agent::DEFAULT_TRACE_TIMEOUT, Duration::from_millis),
        };
        match engine.request(Request::Trace(spec))? {
            Reply::Trace(table) => Ok(format!("{}{}", table.text(), self.output_tail())),
            other => Err(Failure::Tool(format!("unexpected answer {other:?}"))),
        }
    }

    /// Wait for a stop or the exit after `epoch`, then say where the program is: the stop's
    /// reason, thread and top frame, or its exit code, and what it wrote meanwhile. The
    /// program is paused when `wait` passes first, or when the call is cancelled.
    fn wait_and_describe(&self, engine: &Engine, epoch: u64, wait: Duration) -> Answer {
        let deadline = Instant::now() + wait;
        let mut timed_out = false;
        {
            let mut v = self.shared.view.lock().unwrap();
            while v.epoch == epoch {
                let left = deadline.saturating_duration_since(Instant::now());
                let cancelled = self.running.lock().unwrap().as_ref().is_some_and(|(id, _, _)| CANCELLED_IDS.lock().unwrap().contains(id));
                if left.is_zero() || cancelled {
                    timed_out = true;
                    break;
                }
                v = self.shared.changed.wait_timeout(v, left.min(Duration::from_millis(100))).unwrap().0;
            }
        }
        if timed_out {
            let epoch = self.shared.view.lock().unwrap().epoch;
            engine.request(Request::Pause)?;
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut v = self.shared.view.lock().unwrap();
            while v.epoch == epoch && !Instant::now().ge(&deadline) {
                v = self.shared.changed.wait_timeout(v, Duration::from_millis(100)).unwrap().0;
            }
        }
        let (stop, exited) = {
            let v = self.shared.view.lock().unwrap();
            (v.stop.clone(), v.exited)
        };
        let mut text = match (stop, exited) {
            (_, Some(code)) => format!("the program exited with code {code}"),
            (Some((reason, thread_id)), None) => {
                let mut text = format!("stopped ({}) on thread {thread_id}", reason_text(&reason));
                if timed_out {
                    text = format!("paused after {} ms without a stop; {text}", wait.as_millis());
                }
                if let Ok(Reply::StackTrace { frames, .. }) = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }) {
                    if let Some(top) = frames.first() {
                        text.push_str(&format!(" in {}", top.name));
                        if let Some(source) = &top.source {
                            text.push_str(&format!(" at {source}:{}", top.line));
                        }
                    }
                }
                text
            }
            (None, None) => format!("still running after {} ms", wait.as_millis()),
        };
        text.push_str(&self.output_tail());
        Ok(text)
    }

    /// What the program wrote since the last answer, its tail, as a section of this answer.
    fn output_tail(&self) -> String {
        let taken = std::mem::take(&mut self.shared.view.lock().unwrap().output);
        if taken.is_empty() {
            return String::new();
        }
        let count = taken.chars().count();
        let tail: String = if count > OUTPUT_TAIL { taken.chars().skip(count - OUTPUT_TAIL).collect() } else { taken };
        let cut = if count > OUTPUT_TAIL { format!(" (the last {OUTPUT_TAIL} of {count} characters)") } else { String::new() };
        format!("\n--- program output since the last call{cut} ---\n{tail}")
    }
}

/// The ids a `notifications/cancelled` named, for a waiting tool to notice.
static CANCELLED_IDS: Mutex<Vec<String>> = Mutex::new(Vec::new());

// ------------------------------------------------------------------ the server

pub fn serve() -> i32 {
    let (input, output) = match crate::dap::protocol_handles() {
        Ok(h) => h,
        Err(e) => {
            eprintln!("hexdbg mcp: the protocol's stdin and stdout could not be duplicated: {e}");
            return 1;
        }
    };
    let out = Arc::new(Out { out: Mutex::new(output), cancelled: Mutex::new(HashSet::new()) });
    let running: Arc<Mutex<Option<(String, u64, Arc<Engine>)>>> = Arc::default();
    let (queue, queued) = std::sync::mpsc::channel::<Value>();

    let worker = {
        let out = out.clone();
        let running = running.clone();
        std::thread::Builder::new()
            .name("hexdbg-mcp-worker".into())
            .spawn(move || {
                let mut session = Session { shared: Arc::default(), engine: None, breakpoints: HashMap::new(), running, ticket: AtomicU64::new(1) };
                while let Ok(msg) = queued.recv() {
                    handle(&mut session, &out, &msg);
                }
                // stdin closed: the client is done. End the program with the session.
                if let Some(engine) = session.engine.take() {
                    let _ = engine.request(Request::Disconnect { terminate: true });
                }
            })
            .expect("spawn the worker")
    };

    for line in BufReader::new(input).lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                out.error(&Value::Null, PARSE_ERROR, &format!("Parse error: {e}"));
                continue;
            }
        };
        if !msg.is_object() || msg["jsonrpc"] != "2.0" {
            out.error(&msg.get("id").cloned().unwrap_or(Value::Null), INVALID_REQUEST, "Invalid Request: expected one JSON-RPC 2.0 message");
            continue;
        }
        let Some(method) = msg["method"].as_str() else {
            // A response to a request of ours; this server sends none.
            continue;
        };
        match (method, msg.get("id")) {
            ("ping", Some(id)) => out.result(id, json!({})),
            ("notifications/cancelled", None) => {
                let id = msg["params"]["requestId"].to_string();
                let mut cancelled = out.cancelled.lock().unwrap();
                if let Some((running_id, ticket, engine)) = running.lock().unwrap().as_ref() {
                    if *running_id == id {
                        engine.cancel(*ticket);
                        CANCELLED_IDS.lock().unwrap().push(id.clone());
                    }
                }
                cancelled.insert(id);
            }
            (_, None) => {} // Other notifications (`notifications/initialized`) need nothing.
            (_, Some(_)) => {
                if queue.send(msg).is_err() {
                    break;
                }
            }
        }
    }
    drop(queue);
    let _ = worker.join();
    0
}

fn handle(session: &mut Session, out: &Out, msg: &Value) {
    let id = &msg["id"];
    let params = &msg["params"];
    match msg["method"].as_str().unwrap_or("") {
        "initialize" => {
            let asked = params["protocolVersion"].as_str().unwrap_or(LATEST);
            let version = if SUPPORTED.contains(&asked) { asked } else { LATEST };
            out.result(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": { "name": "hexdbg", "title": "hexdbg .NET debugger (experimental agent surface)", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": INSTRUCTIONS,
                }),
            );
        }
        "tools/list" => out.result(id, json!({ "tools": tools() })),
        "tools/call" => {
            let Some(name) = params["name"].as_str() else {
                out.error(id, INVALID_PARAMS, "tools/call needs a tool name");
                return;
            };
            let args = match &params["arguments"] {
                Value::Null => json!({}),
                v @ Value::Object(_) => v.clone(),
                _ => {
                    out.error(id, INVALID_PARAMS, "tools/call arguments must be an object");
                    return;
                }
            };
            // Every tool's schema says `additionalProperties: false`; held to it here, so a
            // misspelt argument (`max_hits` for `maxHits`) is a tool error naming the ones the
            // tool takes, not silently dropped for its default (found 2026-10-24: a trace
            // asked for 5 rows collected 100).
            if let Some(unknown) = unknown_argument(name, &args) {
                out.result(id, json!({ "content": [{ "type": "text", "text": unknown }], "isError": true }));
                return;
            }
            let ticket = session.ticket.fetch_add(1, Ordering::SeqCst);
            if let Some(engine) = &session.engine {
                engine.issue_as(ticket);
                *session.running.lock().unwrap() = Some((id.to_string(), ticket, engine.clone()));
            }
            let answer = session.call(name, &args);
            if let Some((_, _, engine)) = session.running.lock().unwrap().take() {
                engine.issue_as(0);
            }
            CANCELLED_IDS.lock().unwrap().retain(|c| *c != id.to_string());
            match answer {
                Ok(text) => out.result(id, json!({ "content": [{ "type": "text", "text": text }], "isError": false })),
                Err(Failure::Tool(text)) => out.result(id, json!({ "content": [{ "type": "text", "text": text }], "isError": true })),
                Err(Failure::Params(text)) => out.error(id, INVALID_PARAMS, &text),
            }
        }
        other => out.error(id, METHOD_NOT_FOUND, &format!("Method not found: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn an_argument_the_schema_does_not_list_is_refused() {
        let refused = super::unknown_argument("trace", &json!({ "file": "a.cs", "line": 3, "max_hits": 5 })).expect("refused");
        assert!(refused.starts_with("trace does not take 'max_hits'; it takes ") && refused.contains("maxHits"), "{refused}");
        assert_eq!(super::unknown_argument("trace", &json!({ "file": "a.cs", "line": 3, "maxHits": 5 })), None);
        assert!(super::unknown_argument("terminate", &json!({ "now": true })).unwrap().ends_with("it takes no arguments"));
    }
}
