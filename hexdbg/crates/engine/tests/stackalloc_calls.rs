//! `localloc`, a pointer to a string's characters, and the address of an element of an array
//! the evaluation built -- the three interpreter walls the expanded form of a `params
//! ReadOnlySpan<T>` call stopped at (2026-11-13; `EVALUATOR.md`, "three pointer walls").
//!
//! Two corpus files, both in `difftest/corpus/Extensions`: `Stackalloc.cs`, whose methods
//! compute over `stackalloc` memory and answer what they found there, and `Params.cs`. Every
//! value below is the C# compiler's, measured by `difftest/tools/compiler_sweep.py --set
//! stack` and `--set strings` over the same text (.NET 10 SDK).
//!
//! - **A `localloc` block is bytes**, read and written at the width each instruction names,
//!   under `never`: nothing is called in the program. What cannot be modelled exactly is
//!   refused by name -- memory read before it is written where the method does not zero its
//!   locals, a pointer that leaves its block or outlives its frame, a pointer as a number.
//! - **CoreLib's own `stackalloc` users** that a watch writes: `Split(',')` and `Trim('x',
//!   'y')` answer, under `always` (they end in `Substring`, which is made in the program).
//! - **What is still refused** names the wall it now reaches: a JIT placeholder.
//!
//! Until 2026-11-13 every row of the first three tables was refused: "localloc (0xfe0f) ...
//! is an opcode this interpreter does not implement", "taking the address of a field of a
//! string this evaluation built", "taking the address of a value this evaluation holds
//! itself". So the tables fail with the change off.
//!
//! Needs `dotnet` and dbgshim (NuGet `Microsoft.Diagnostics.DbgShim.<rid>`); fails rather
//! than skips without them.

mod common;

use std::sync::mpsc::Receiver;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use common::{built, marker_line, repo_root, wait_stopped};
use engine::{DebugEvent, Engine, EvalContext, FuncEvalOverrides, LaunchConfig, LineBreakpoint, Reply, Request, Variable};

/// One debuggee at a time (`gates.rs`, 2026-09-25).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct Stop {
    engine: Engine,
    _events: Receiver<DebugEvent>,
    frame_id: u32,
    _one: MutexGuard<'static, ()>,
}

impl Stop {
    fn at_main(mode: &str) -> Stop {
        let one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dll = built("Extensions");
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
                func_eval: FuncEvalOverrides { mode: Some(mode.into()), timeout_ms: None },
            }))
            .expect("launch");
        let source = repo_root().join("difftest/corpus/Extensions/Program.cs");
        let breakpoint = LineBreakpoint { line: marker_line(&source, "main"), ..Default::default() };
        engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![breakpoint] }).unwrap();
        engine.request(Request::ConfigurationDone).unwrap();
        let (_, thread_id) = wait_stopped(&events, Duration::from_secs(60));
        let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
        Stop { engine, _events: events, frame_id: frames[0].id, _one: one }
    }

    fn eval(&self, expression: &str) -> Result<(String, String), String> {
        match self.engine.request(Request::Evaluate { expression: expression.into(), frame_id: Some(self.frame_id), context: EvalContext::Repl }) {
            Ok(Reply::Evaluate(Variable { value, type_name, .. })) => Ok((value, type_name)),
            Ok(other) => panic!("unexpected reply {other:?}"),
            Err(e) => Err(e.to_string()),
        }
    }

    fn check(&self, mode: &str, table: &[(&str, &str, &str)]) {
        for (expression, value, ty) in table {
            assert_eq!(self.eval(expression), Ok((value.to_string(), ty.to_string())), "{expression} under {mode}");
        }
    }

    fn refusal(&self, expression: &str) -> String {
        match self.eval(expression) {
            Err(message) => message,
            Ok(answer) => panic!("{expression} answered {answer:?}"),
        }
    }
}

impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.engine.request(Request::Disconnect { terminate: true });
    }
}

/// The program's own methods over `stackalloc` memory, interpreted to the end. `vi` is -7,
/// `vl` -9, `pwords[1]` "b". `Narrow(200)` is `(sbyte)200 * 100000 + (ushort)200`;
/// `Bytes()` the first and last byte of the long `0x0102030405060708`, little-endian;
/// `Sum(2)` reads two elements nothing wrote, which the method's header zeroed.
const MODELLED: [(&str, &str, &str); 19] = [
    ("Stack.Sum(0)", "0", "int"),
    ("Stack.Sum(2)", "3", "int"),
    ("Stack.Sum(9)", "10", "int"),
    ("Stack.Walk(3)", "32", "int"),
    ("Stack.Walk(256)", "8", "int"),
    ("Stack.Bytes()", "801", "int"),
    ("Stack.Narrow(200)", "-5599800", "int"),
    ("Stack.Narrow(70000)", "11204464", "int"),
    ("Stack.Narrow(vi)", "-634471", "int"),
    ("Stack.Doubles()", "3.850000001490116", "double"),
    ("Stack.Chars(\"ab\")", "195", "int"),
    ("Stack.Chars(\"abcdefghij\")", "804", "int"),
    ("Stack.Chars(pwords[1])", "98", "int"),
    ("Stack.Flags()", "true", "bool"),
    ("Stack.Longs(vl)", "-45", "long"),
    ("Stack.Filled()", "18", "int"),
    ("Stack.Written()", "7", "int"),
    ("Stack.Sum(2) + Stack.Walk(1)", "19", "int"),
    ("Stack.Sum(Stack.Sum(2))", "6", "int"),
];

#[test]
fn a_stackalloc_block_is_bytes_read_at_the_width_each_instruction_names() {
    // `never`: every row is interpreted; nothing is called in the program for any of them.
    Stop::at_main("never").check("never", &MODELLED);
}

/// What the interpreter cannot model exactly, it refuses -- and says which rule. The compiled
/// program answers each of these with whatever its stack held (`Unwritten()` printed 32669
/// on the run that measured the table above), which is why none of them is answered here.
#[test]
fn what_a_stackalloc_block_cannot_answer_is_refused_by_name() {
    let stop = Stop::at_main("never");
    for (expression, sentence) in [
        ("Stack.Unwritten()", "reading stackalloc memory that nothing has written yet, in a method that does not zero its locals"),
        ("Stack.HalfWritten()", "reading stackalloc memory that nothing has written yet"),
        ("Stack.Outside()", "a read of 4 byte(s) that runs past the end of the stackalloc block it points into (16 bytes)"),
        ("Stack.Before()", "pointer arithmetic that leaves the stackalloc block it started in"),
        ("Stack.Address()", "converting a pointer the evaluation holds to an integer"),
        ("Stack.Aligned()", "'and' on a pointer the evaluation holds, as though it were a number"),
        ("Stack.Dangling()", "a pointer into the stackalloc memory of a method that has already returned is not followed"),
        ("Stack.Ordered()", "ordering two pointers that do not point into the same stackalloc block or string"),
        ("Stack.Pair()", "the size of 'Extensions.Stack.Two' is not known to the interpreter"),
    ] {
        let refusal = stop.refusal(expression);
        assert!(refusal.contains(sentence), "{expression}: {refusal}");
    }
}

/// CoreLib's `stackalloc` users a watch writes, bound (as the compiler binds them on .NET 9
/// and 10) to the `params ReadOnlySpan<char>` overloads. `Split` gathers its separators'
/// positions in a `stackalloc int[]` through a span over the string's characters; `Trim`
/// takes the address of the gathered array (`fixed`) and walks it as a `char*`. On a literal,
/// on a string the program holds, and on one a call in the expression made.
const CORELIB: [(&str, &str, &str); 21] = [
    ("\"a,b\".Split(',')[1]", "\"b\"", "string"),
    ("\"abc\".Split(',').Length", "1", "int"),
    ("\"a,b,,c\".Split(',').Length", "4", "int"),
    ("\"a,b,,c\".Split(',')[2]", "\"\"", "string"),
    ("\"a,b,,c\".Split(',')[3]", "\"c\"", "string"),
    ("\",a,\".Split(',').Length", "3", "int"),
    ("\"a,b;c\".Split(',', ';').Length", "3", "int"),
    ("\"a,b;c d\".Split(',', ';', ' ').Length", "4", "int"),
    ("\"a b\".Split().Length", "2", "int"),
    ("pwords[0].Split(',').Length", "1", "int"),
    ("string.Join(\"-\", pwords).Split('-').Length", "3", "int"),
    ("string.Join(\"-\", pwords).Split('-')[2]", "\"c\"", "string"),
    ("\"xyabyx\".Trim('x', 'y')", "\"ab\"", "string"),
    ("\"xyab\".TrimStart('x', 'y')", "\"ab\"", "string"),
    ("\"abxy\".TrimEnd('x', 'y')", "\"ab\"", "string"),
    ("pwords[2].Trim('c', 'x')", "\"\"", "string"),
    ("string.Join(\"-\", pwords).Trim('a', 'c')", "\"-b-\"", "string"),
    // One value: `JoinCore` returns it before its `stackalloc`, but not before it makes a
    // span over the separator -- a string the evaluation holds.
    ("string.Join(\",\", \"a\")", "\"a\"", "string"),
    ("string.Join(\",\", vi)", "\"-7\"", "string"),
    ("string.Join(\",\", pwords[0])", "\"a\"", "string"),
    ("string.Join(null, vi)", "\"-7\"", "string"),
];

#[test]
fn split_and_trim_run_through_their_stackalloc_and_fixed_buffers() {
    Stop::at_main("always").check("always", &CORELIB);
}

/// **An override declared under a closed generic base is the one that runs** (found on the
/// way, 2026-11-13; `corpus/Extensions/Overrides.cs`). `IntShelf : Shelf<int>` overrides
/// `Put(T)` as `Put(int)`: two signatures that are never the same bytes. Dispatch compared
/// bytes, missed the override and ran the base's body -- each base body here answers a
/// negative number, so until then `Shelves.Put(3)` answered -1 (the program: 103). Reached
/// through CoreLib once a span over a string could be made: `"abc".LastIndexOf("l")` ran
/// `SearchValues<T>.IndexOfAnyExcept`'s base body, `throw new UnreachableException()`, and
/// reported a throw the program never makes. `PutTwo` is not overridden by `IntShelf` and
/// must stay the base's.
#[test]
fn an_override_under_a_closed_generic_base_is_dispatched_to() {
    Stop::at_main("never").check(
        "never",
        &[
            ("Shelves.Put(3)", "103", "int"),
            ("Shelves.PutTwo(3)", "-2", "int"),
            ("Shelves.Pair(3)", "303", "int"),
            ("Shelves.Plain(3)", "403", "int"),
            ("Shelves.Top(3)", "3009", "int"),
            ("Shelves.TopPair(3)", "303", "int"),
            ("Shelves.Base(3)", "-1", "int"),
        ],
    );
    Stop::at_main("always").check(
        "always",
        &[("\"abc\".LastIndexOf(\"l\")", "-1", "int"), ("\"Hello, World\".LastIndexOf(\"l\")", "10", "int")],
    );
}

/// Past the three walls, the next one is named: every row here now runs through its
/// `stackalloc` and stops at a JIT placeholder, which stays refused (`CLAUDE.md`; each
/// placeholder is admitted by its own decision, `EVALUATOR.md` section 8). No row answers
/// with anything but the program's value.
#[test]
fn what_lies_past_the_walls_is_a_jit_placeholder_and_is_named() {
    let stop = Stop::at_main("always");
    for (expression, wall) in [
        // `ValueStringBuilder.Append(string)`: `string.CopyTo(Span<char>)` is a `Memmove`.
        ("string.Join(\",\", vi, vd)", "'System.Runtime.CompilerServices.Unsafe.As' is a placeholder"),
        ("string.Format(\"{0}{1}{2}{3}\", 1, 2, 3, 4)", "'System.Runtime.CompilerServices.Unsafe.As' is a placeholder"),
        ("System.IO.Path.Combine(\"a\", \"b\", \"c\", \"d\", \"e\")", "'System.Runtime.CompilerServices.Unsafe.As' is a placeholder"),
        // More than three separators: `ProbabilisticMap`, read as `uint`s. Since 2026-12-11 its
        // `Sse41`/`AdvSimd` checks answer `false` (the `Isa.IsSupported` family), so the
        // scalar branch is taken and stops at `Unsafe.Add`, where the vector one stopped at `As`.
        ("\"a,b;c d.e\".Split(',', ';', ' ', '.').Length", "'System.Runtime.CompilerServices.Unsafe.Add' is a placeholder"),
        // `new ReadOnlySpan<char>(in separator)`.
        ("string.Join('-', \"a\", \"b\")", "'System.Runtime.CompilerServices.Unsafe.AsRef' is a placeholder"),
    ] {
        let refusal = stop.refusal(expression);
        assert!(refusal.contains(wall), "{expression}: {refusal}");
        assert!(!refusal.contains("localloc"), "{expression}: {refusal}");
    }
}
