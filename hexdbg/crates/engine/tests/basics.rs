//! The golden-value test `NEXT.md` notes Phase 0 lacks, done small: launch
//! `difftest/corpus/Basics`, stop at entry, set the `probe` breakpoint, continue, and check
//! values the *source* says (`text == "hello"`, five numbers, `chain.Next.Name == "tail"`).
//! Differential testing cannot catch every arm being wrong the same way; this can, for
//! the handful of facts it asserts.
//!
//! Needs `dotnet` and dbgshim (NuGet `Microsoft.Diagnostics.DbgShim.<rid>`); fails rather
//! than skips without them.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use engine::{DebugEvent, Engine, LaunchConfig, LineBreakpoint, Reply, Request, StopReason, Variable};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(3).unwrap().to_path_buf()
}

fn built(project: &str) -> PathBuf {
    let dir = repo_root().join("difftest").join("corpus").join(project);
    let dll = dir.join("bin").join("Debug").join("net10.0").join(format!("{project}.dll"));
    if !dll.is_file() {
        let status = Command::new("dotnet")
            .args(["build", "-f", "net10.0", "-c", "Debug", "-v", "q", "--nologo"])
            .arg(&dir)
            .status()
            .expect("dotnet must be installed to build the corpus");
        assert!(status.success(), "dotnet build failed for {project}");
    }
    dll
}

fn marker_line(source: &Path, name: &str) -> u32 {
    let text = std::fs::read_to_string(source).unwrap();
    text.lines()
        .position(|l| l.contains(&format!("// BREAK: {name}")))
        .map(|i| i as u32 + 1)
        .unwrap_or_else(|| panic!("no marker {name}"))
}

fn wait_stopped(events: &Receiver<DebugEvent>, timeout: Duration) -> (StopReason, u32) {
    let deadline = Instant::now() + timeout;
    loop {
        let left = deadline.checked_duration_since(Instant::now()).expect("timed out waiting for a stop");
        match events.recv_timeout(left).expect("engine event") {
            DebugEvent::Stopped { reason, thread_id } => return (reason, thread_id),
            DebugEvent::Exited { code } => panic!("program exited with {code} before stopping"),
            DebugEvent::Output(chunk) => eprint!("[debuggee] {}", chunk.text),
            _ => {}
        }
    }
}

fn variables(engine: &Engine, reference: u32) -> Vec<Variable> {
    match engine.request(Request::Variables { reference, start: 0, count: None }).unwrap() {
        Reply::Variables(v) => v,
        other => panic!("unexpected reply {other:?}"),
    }
}

fn var<'a>(vars: &'a [Variable], name: &str) -> &'a Variable {
    vars.iter().find(|v| v.name == name).unwrap_or_else(|| panic!("no variable {name} in {:?}", vars.iter().map(|v| &v.name).collect::<Vec<_>>()))
}

#[test]
fn basics_stops_at_entry_then_at_probe_and_reads_what_the_source_says() {
    let dll = built("Basics");
    let source = repo_root().join("difftest/corpus/Basics/Program.cs");
    let probe = marker_line(&source, "probe");

    let (engine, events) = Engine::start().expect("engine (needs dbgshim)");
    engine
        .request(Request::Launch(LaunchConfig {
            program: dll.clone(),
            args: vec![],
            cwd: Some(dll.parent().unwrap().to_path_buf()),
            env: vec![],
            stop_at_entry: true,
            just_my_code: true,
            step_filtering: true,
        }))
        .expect("launch");

    // Breakpoints before configurationDone: resolved through the program's PDB, so the
    // answer is verified with the real line even though no module has loaded yet.
    let statuses = match engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![LineBreakpoint { line: probe, condition: None }] }).unwrap() {
        Reply::Breakpoints(s) => s,
        other => panic!("{other:?}"),
    };
    assert_eq!(statuses.len(), 1);
    assert!(statuses[0].verified, "{statuses:?}");
    assert_eq!(statuses[0].line, Some(probe));

    engine.request(Request::ConfigurationDone).unwrap();

    // 1. stopAtEntry — not optional (NEXT.md, sharpdbg#47).
    let (reason, thread_id) = wait_stopped(&events, Duration::from_secs(60));
    assert_eq!(reason, StopReason::Entry);
    let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 20 }).unwrap() else { panic!() };
    assert!(!frames.is_empty());
    assert!(frames[0].name.starts_with("Basics.Program.Main("), "top frame at entry: {}", frames[0].name);
    assert!(frames[0].source.as_deref().is_some_and(|s| s.ends_with("Program.cs")));

    // 2. continue to the breakpoint.
    engine.request(Request::Continue).unwrap();
    let (reason, thread_id) = wait_stopped(&events, Duration::from_secs(60));
    assert_eq!(reason, StopReason::Breakpoint(vec![statuses[0].id]));

    let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 20 }).unwrap() else { panic!() };
    assert_eq!(frames[0].line, probe);
    assert!(frames[0].name.starts_with("Basics.Program.Probe("), "{}", frames[0].name);
    assert!(frames[1].name.starts_with("Basics.Program.Main("), "{}", frames[1].name);

    // The thread the stop was reported on is listed, and it is the main thread: the
    // program never named it, so the name is the debugger's, and "Main Thread" is the
    // one every client shows (README "The thread list": sharpdbg names another thread
    // that, and this one "<No Name>").
    let Reply::Threads(threads) = engine.request(Request::Threads).unwrap() else { panic!() };
    let stopped = threads.iter().find(|t| t.id == thread_id).unwrap_or_else(|| panic!("thread {thread_id} not listed in {threads:?}"));
    assert_eq!(stopped.name, "Main Thread");

    let Reply::Scopes(scopes) = engine.request(Request::Scopes { frame_id: frames[0].id }).unwrap() else { panic!() };
    assert_eq!(scopes.len(), 1);
    assert_eq!(scopes[0].name, "Locals");
    let locals = variables(&engine, scopes[0].reference);

    // What the source says.
    assert_eq!(var(&locals, "text").value, "\"hello\"");
    assert_eq!(var(&locals, "text").type_name, "string");
    assert_eq!(var(&locals, "flag").value, "true");
    assert_eq!(var(&locals, "ratio").value, "1.5");
    assert_eq!(var(&locals, "ratio").type_name, "double");
    assert_eq!(var(&locals, "missing").value, "null");
    assert_eq!(var(&locals, "missing").type_name, "string");
    assert_eq!(var(&locals, "total").value, "0"); // not yet assigned on the BREAK line
    let numbers = var(&locals, "numbers");
    assert_eq!(numbers.value, "{int[5]}");
    assert_eq!(numbers.type_name, "int[]");
    assert_eq!(numbers.indexed, Some(5));
    let elements = variables(&engine, numbers.reference);
    assert_eq!(elements.iter().map(|e| e.value.as_str()).collect::<Vec<_>>(), ["3", "1", "4", "1", "5"]);
    assert_eq!(elements[0].name, "[0]");
    // A collection reads as its elements, with the fields under `Raw View` (Phase 2,
    // `collections.rs`). The source says `new List<string> { "alpha", "beta" }`, so that
    // is what the pane has to show -- not `_items`, `_size`, `_version`.
    let names = var(&locals, "names");
    assert_eq!(names.type_name, "System.Collections.Generic.List<string>");
    assert_eq!(names.value, "Count = 2");
    assert_eq!((names.indexed, names.named), (Some(2), Some(1)));
    let listed = variables(&engine, names.reference);
    assert_eq!(listed.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["[0]", "[1]", "Raw View"]);
    assert_eq!(listed[0].value, "\"alpha\"");
    assert_eq!(listed[1].value, "\"beta\"");
    // The backing array is two elements into a four-element array; the view shows the two.
    let raw = variables(&engine, var(&listed, "Raw View").reference);
    assert_eq!(var(&raw, "_size").value, "2");
    assert_eq!(var(&raw, "_items").value, "{string[4]}");

    // A dictionary's children are named by their keys and valued by their values.
    let lookup = var(&locals, "lookup");
    assert_eq!(lookup.type_name, "System.Collections.Generic.Dictionary<string, int>");
    assert_eq!(lookup.value, "Count = 2");
    let pairs = variables(&engine, lookup.reference);
    assert_eq!(pairs.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["[\"one\"]", "[\"two\"]", "Raw View"]);
    assert_eq!((pairs[0].value.as_str(), pairs[1].value.as_str()), ("1", "2"));
    let chain = var(&locals, "chain");
    assert_eq!(chain.value, "{Basics.Node}");
    let node = variables(&engine, chain.reference);
    assert_eq!(var(&node, "Id").value, "1");
    assert_eq!(var(&node, "Name").value, "\"head\"");
    let next = variables(&engine, var(&node, "Next").reference);
    assert_eq!(var(&next, "Name").value, "\"tail\"");
    assert_eq!(var(&next, "Next").value, "null");

    // 3. evaluate: the Phase 1 forms, and a refusal that says why.
    let eval = |e: &str| engine.request(Request::Evaluate { expression: e.to_string(), frame_id: Some(frames[0].id) });
    let Reply::Evaluate(v) = eval("chain.Next.Name").unwrap() else { panic!() };
    assert_eq!(v.value, "\"tail\"");
    let Reply::Evaluate(v) = eval("numbers[2]").unwrap() else { panic!() };
    assert_eq!(v.value, "4");
    // `text.Length` runs String's getter, which reads `_stringLength` -- a field ICorDebug
    // will not hand over, because a string is an `ICorDebugStringValue` and `GetFieldValue`
    // answers E_INVALIDARG for its internals. The engine answers it from the string itself,
    // in UTF-16 code units. Before this, every `String.CompareTo` stopped on its first line,
    // which is what `SortedList<string, V>` runs for every lookup.
    let Reply::Evaluate(v) = eval("text.Length").unwrap() else { panic!() };
    assert_eq!((v.value.as_str(), v.type_name.as_str()), ("5", "int"), "\"hello\" is five UTF-16 units");
    let Reply::Evaluate(v) = eval("numbers.Length").unwrap() else { panic!() };
    assert_eq!((v.value.as_str(), v.type_name.as_str()), ("5", "int"));
    // A collection view answers `Count` and a positional index without a func-eval: the
    // number and the element are in the fields the view already reads (Phase 2).
    let Reply::Evaluate(v) = eval("names.Count").unwrap() else { panic!() };
    assert_eq!((v.value.as_str(), v.type_name.as_str()), ("2", "int"));
    let Reply::Evaluate(v) = eval("names[1]").unwrap() else { panic!() };
    assert_eq!(v.value, "\"beta\"");
    let Reply::Evaluate(v) = eval("lookup.Count").unwrap() else { panic!() };
    assert_eq!(v.value, "2");
    // Past the end is an out-of-range answer, not a refusal: the view knows the count.
    let err = eval("names[9]").unwrap_err().to_string();
    assert!(err.contains("outside the bounds"), "{err}");
    // But a dictionary is NOT indexed by position -- `lookup[0]` is C# for "the value
    // under the key 0", so it must never hand back the first entry. M4 runs the real
    // indexer, and the refusal is now the one C# gives (CS1503): the key is a `string` and
    // `0` is not one. Before M4 this was the generic "get_Item is a func-eval and Phase 3".
    let err = eval("lookup[0]").unwrap_err().to_string();
    assert!(err.contains("cannot convert from 'int' to 'string'"), "must not answer positionally: {err}");
    let err = eval("nope").unwrap_err().to_string();
    assert!(err.contains("does not exist"), "{err}");

    // 3b. The four paths the M3c review found wrong on 2026-09-15 and item 8a fixed on
    // 2026-09-17. `Basics.Probes` exists for these and for nothing else; each one was a
    // *wrong answer* rather than a refusal, which is the kind no scenario catches by
    // itself, and none of them was reachable from a corpus row until these members existed.

    // `(int?)(object)0`: `box` asked `nullable_of` and `unbox.any` did not, so the round
    // trip lost the nullable and `HasValue` read the value -- false, for a nullable that
    // holds zero.
    let Reply::Evaluate(v) = eval("Basics.Probes.ZeroThroughObjectHasValue").unwrap() else { panic!() };
    assert_eq!(v.value, "true", "(int?)(object)0 holds a value");

    // `x is IFoo`: answered false, silently, because the class chain has no interfaces on
    // it; then refused, because refusing was the only other honest answer. M4 reads the
    // interface table, so it is answered -- and `false` here is the *right* false, from a
    // walk that saw every row rather than from a walk that could not see any. Both oracles
    // answer `false` too, which is what makes this one corroborated rather than asserted.
    let Reply::Evaluate(v) = eval("Basics.Probes.BoxedIsLabelled").unwrap() else { panic!() };
    assert_eq!(v.value, "false", "a boxed int does not implement ILabelled");
    // The same line, the same boxed int, against an interface it does implement: this is
    // what says the walk is looking rather than defaulting to false. It also exercises the
    // half that was wrong first time round -- `System.Int32` carries a dozen *generic*
    // interface rows, and treating each as a hole made the walk never complete.
    let Reply::Evaluate(v) = eval("Basics.Probes.BoxedIsComparable").unwrap() else { panic!() };
    assert_eq!(v.value, "true", "a boxed int does implement IComparable");

    // `default(Colour)` through a generic: the zero of an enum is the underlying zero, so
    // it compares equal to the enum's own zero. It was a one-field struct, equal to nothing.
    let Reply::Evaluate(v) = eval("Basics.Probes.ZeroColourIsNone").unwrap() else { panic!() };
    assert_eq!(v.value, "true", "an enum's zero compares equal to its own zero value");

    // `(long)(object)5`: unboxing is exact (III.4.32), and the box's type was never
    // compared with the token, so this answered 5. A throw is what the program does, and a
    // throw reads differently from a refusal -- section 8 question 4.
    let err = eval("Basics.Probes.FiveAsLong").unwrap_err().to_string();
    assert!(err.contains("InvalidCastException"), "unboxing to the wrong type raises: {err}");

    // 4. run to the end.
    engine.request(Request::Continue).unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut exited = None;
    let mut terminated = false;
    while exited.is_none() || !terminated {
        let left = deadline.checked_duration_since(Instant::now()).expect("timed out waiting for exit");
        match events.recv_timeout(left).expect("event") {
            DebugEvent::Exited { code } => exited = Some(code),
            DebugEvent::Terminated => terminated = true,
            DebugEvent::Stopped { reason, .. } => panic!("unexpected stop {reason:?}"),
            _ => {}
        }
    }
    assert_eq!(exited, Some(0));
}
