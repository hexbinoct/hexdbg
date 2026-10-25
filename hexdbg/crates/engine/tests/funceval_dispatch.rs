//! What the user's two decisions' slice found (2026-10-20, `EVALUATOR.md` section 8 question
//! 10, "Built ... the bugs the two slices found"), each at the stop and with the expression
//! the harness found it on where there is one, and on `corpus/FuncEval`'s `Dispatch` (appended
//! for this) where the class needed a case of its own:
//!
//! 1. **A wrong answer**: `RuntimeMethodInfo.IsCollectible` answered `true`. Not the read-back
//!    of a QCall's `Interop.BOOL`, as suspected: no call was made at all. The override walk
//!    read `mdFinal` (0x0020) as `mdNewSlot` (0x0100), so `RuntimeType`'s `sealed override
//!    IsCollectible` was skipped and `MemberInfo`'s `=> true` ran; and a `new virtual` was
//!    taken as an override. Also: a C# 9 covariant override (by `MethodImpl`) was never found.
//! 2. A listing's base-class row (`ReturnType (System.Reflection.MethodInfo)`) ran the base
//!    getter without dispatch: `NotImplementedException` from a `virtual`, "execution ran past
//!    the end of the method body" from an `abstract` (whose body is empty).
//! 3. A value type named by a `TypeDef` or `TypeRef` resolved as a class (the runtime takes
//!    the element type it is told), so `new InvokerArgFlags[n]` held null references and
//!    `flags[i] |= ...` refused as "or on an object reference and a 32-bit integer".
//! 4. `constrained. T callvirt` on a struct that does not override the method passed the
//!    pointer to `Object.Equals` where III.2.1 boxes it (`dictmims[myInts[k]]`), and a boxed
//!    struct never dispatched to `ValueType`'s overrides.
//! 5. `DateTime` rendered `{System.DateTime}` under `always`: three walls, each a bug -- `ldobj`
//!    through a struct receiver, a `[ThreadStatic]` with no storage closing escalation for the
//!    rest of the request, and two type handles that could not be compared.

mod common;

use std::sync::mpsc::Receiver;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use common::{built, marker_line, repo_root, wait_stopped};
use engine::{DebugEvent, Engine, Error, EvalContext, FuncEvalOverrides, LaunchConfig, LineBreakpoint, Reply, Request, Variable};

/// One debuggee at a time (`gates.rs`, 2026-09-25).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct Stop {
    engine: Engine,
    _events: Receiver<DebugEvent>,
    frame_id: u32,
    _one: MutexGuard<'static, ()>,
}

impl Stop {
    fn at(project: &str, marker: &str, mode: &str) -> Stop {
        let one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dll = built(project);
        let source = repo_root().join("difftest/corpus").join(project).join("Program.cs");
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
        let line = marker_line(&source, marker);
        engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![LineBreakpoint { line, ..Default::default() }] }).unwrap();
        engine.request(Request::ConfigurationDone).unwrap();
        let (_, thread_id) = wait_stopped(&events, Duration::from_secs(60));
        let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
        Stop { engine, _events: events, frame_id: frames[0].id, _one: one }
    }

    fn eval(&self, expression: &str) -> Result<Variable, Error> {
        match self.engine.request(Request::Evaluate { expression: expression.into(), frame_id: Some(self.frame_id), context: EvalContext::Watch }) {
            Ok(Reply::Evaluate(v)) => Ok(v),
            Ok(other) => panic!("unexpected reply {other:?}"),
            Err(e) => Err(e),
        }
    }

    fn answer(&self, expression: &str) -> String {
        match self.eval(expression) {
            Ok(v) => {
                assert!(!v.lazy, "{expression} was offered, not answered: {}", v.value);
                v.value
            }
            Err(e) => panic!("{expression}: {e}"),
        }
    }

    fn rows(&self, expression: &str) -> Vec<Variable> {
        let v = self.eval(expression).unwrap_or_else(|e| panic!("{expression}: {e}"));
        assert!(v.reference != 0, "{expression} does not expand: {v:?}");
        match self.engine.request(Request::Variables { reference: v.reference, start: 0, count: None }).unwrap() {
            Reply::Variables(rows) => rows,
            other => panic!("unexpected reply {other:?}"),
        }
    }
}

impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.engine.request(Request::Disconnect { terminate: true });
    }
}

fn row<'a>(rows: &'a [Variable], name: &str) -> &'a Variable {
    rows.iter().find(|v| v.name == name).unwrap_or_else(|| panic!("no row {name}: {:?}", rows.iter().map(|v| &v.name).collect::<Vec<_>>()))
}

/// The wrong answer, at the expression `graphs` found it on: `Boom` is not collectible, as
/// netcoredbg (and the program) say. `RuntimeType.IsCollectible` is a `sealed override`.
#[test]
fn is_collectible_is_answered_by_the_sealed_override() {
    let s = Stop::at("Graphs", "caught", "always");
    assert_eq!(s.answer("error.TargetSite.IsCollectible"), "false");
    assert_eq!(s.answer("error.TargetSite.ReflectedType.IsCollectible"), "false");
}

/// The slot, followed from the declaration down, interpreted with no call (`never`): a
/// `sealed override` takes it, a `new virtual` hides it (and what overrides *that* is not
/// reached through the base), and a covariant return overrides it by `MethodImpl`.
#[test]
fn a_virtual_call_reaches_the_slots_last_override() {
    let s = Stop::at("FuncEval", "funceval", "never");
    assert_eq!(s.answer("FuncEval.Dispatch.KindOf(FuncEval.Dispatch.Polygonal)"), "\"polygon\"");
    assert_eq!(s.answer("FuncEval.Dispatch.KindOf(FuncEval.Dispatch.Hidden)"), "\"shape\"");
    assert_eq!(s.answer("FuncEval.Dispatch.Made(FuncEval.Dispatch.Making)"), "\"covariant\"");
    assert_eq!(s.answer("FuncEval.Dispatch.SidesOf(FuncEval.Dispatch.Polygonal)"), "4");
}

/// A listing's base-class row reads the property as the program would through the base
/// declaration: dispatched, so the override answers (both oracles' rows: their func-eval
/// dispatches a virtual method on its `this`). Interpreted, no call (`never`).
#[test]
fn a_listings_base_row_runs_its_getter_virtually() {
    let s = Stop::at("FuncEval", "funceval", "never");
    let rows = s.rows("FuncEval.Dispatch.Polygonal");
    assert_eq!(row(&rows, "Sides").value, "4");
    assert_eq!(row(&rows, "Sides (FuncEval.Shape)").value, "4", "the base's body throws NotImplementedException");
    assert_eq!(row(&rows, "Kind (FuncEval.Shape)").value, "\"polygon\"", "the base's body answers \"shape\"");
}

/// The rows `graphs` found under `TargetSite`: a `virtual` base getter that throws, and an
/// `abstract` one with no body at all, each answered by the override.
///
/// The listing spends more than one request's 64 calls, so a row past the budget is offered
/// by name; it is read here as a client reads one, by expanding the offer. Where the budget
/// ends moves with what the interpreter answers alone (2026-10-24: a program `Type` compared
/// with a type handle let `ReturnParameter`'s `Name` make its calls, and the base
/// `ReturnType` row went past the budget).
#[test]
fn a_runtime_method_infos_base_rows_are_its_own() {
    let s = Stop::at("Graphs", "caught", "always");
    let rows = s.rows("error.TargetSite");
    let value = |name: &str| {
        let r = row(&rows, name);
        if !r.lazy {
            return r.value.clone();
        }
        match s.engine.request(Request::Variables { reference: r.reference, start: 0, count: None }).unwrap() {
            Reply::Variables(children) => children[0].value.clone(),
            other => panic!("unexpected reply {other:?}"),
        }
    };
    assert_eq!(value("ReturnType (System.Reflection.MethodInfo)"), "{System.Void}");
    assert_eq!(value("ReturnParameter (System.Reflection.MethodInfo)"), value("ReturnParameter"));
    for name in ["ReturnTypeCustomAttributes (System.Reflection.MethodInfo)", "Attributes (System.Reflection.MethodBase)", "Name (System.Reflection.MemberInfo)"] {
        let v = value(name);
        assert!(!v.contains("ran past the end") && !v.contains("NotImplementedException"), "{name}: {v}");
    }
    assert_eq!(value("Name (System.Reflection.MemberInfo)"), "\"Boom\"");
}

/// An array of an enum named by a `TypeDef` holds the enum's zeroes, so `|=` on an element
/// is integer arithmetic (interpreted, `never`); and the `graphs` row that refused at it now
/// gets past it -- and since 2026-10-24 is shown by name, as both oracles show it.
#[test]
fn a_value_type_named_by_a_typedef_is_a_value_type() {
    let s = Stop::at("FuncEval", "funceval", "never");
    assert_eq!(s.answer("FuncEval.Dispatch.Flags(2)"), "21");
    drop(s);
    let s = Stop::at("Graphs", "caught", "always");
    assert_eq!(s.answer("error.TargetSite.InvocationFlags"), "Initialized");
}

/// III.2.1: `constrained.` on a struct that does not override `Equals` boxes it, and the box
/// dispatches to `ValueType.Equals`. At the expression `nc-evalarraysindexers` found it on
/// (netcoredbg and sharpdbg answer "one" and "four"), and on the corpus's own struct key.
#[test]
fn a_struct_without_equals_is_compared_boxed() {
    let s = Stop::at("ported/VSCodeTestEvalArraysIndexers", "BREAK1", "always");
    assert_eq!(s.answer("dictmims[myInts[1]].s"), "\"one\"");
    assert_eq!(s.answer("dictmims[myInts[4]].s"), "\"four\"");
    drop(s);
    let s = Stop::at("FuncEval", "funceval", "always");
    assert_eq!(s.answer("FuncEval.Dispatch.Same(FuncEval.Dispatch.Keys[0], FuncEval.Dispatch.Keys[1])"), "true");
    assert_eq!(s.answer("FuncEval.Dispatch.Same(FuncEval.Dispatch.Keys[0], FuncEval.Dispatch.Keys[2])"), "false");
    // A boxed struct's hash is `ValueType.GetHashCode`'s, as the program computed it.
    assert_eq!(s.answer("FuncEval.Dispatch.HashOfBoxed()"), s.answer("FuncEval.Dispatch.BoxedHash"));
}

/// A boxed struct dispatches before any call: interpreted (`never`), `HashOfBoxed` reaches
/// `ValueType.GetHashCode` and refuses at its placeholder, not `Object.GetHashCode`'s
/// `TryGetHashCode`, which would have hashed the box's identity.
#[test]
fn a_boxed_struct_dispatches_to_value_types_override() {
    let s = Stop::at("FuncEval", "funceval", "never");
    let e = s.eval("FuncEval.Dispatch.HashOfBoxed()").unwrap_err().to_string();
    assert!(e.contains("RuntimeHelpers.GetMethodTable") && !e.contains("TryGetHashCode"), "{e}");
}

/// `usings`' `DateTime.MaxValue` under `always`: rendered by its `ToString()` override, as
/// sharpdbg shows it (Visual Studio's braces). The text is this machine's culture, so it is
/// compared with the program's own `ToString()`. Under `never` nothing is run for a value's
/// presentation, and it is `{System.DateTime}` as before.
#[test]
fn a_datetime_is_rendered_by_its_to_string_under_always() {
    let s = Stop::at("Usings", "usings", "always");
    let text = s.answer("touched.ToString()");
    assert!(text.starts_with("\"12/31/9999") || text.contains("9999"), "{text}");
    assert_eq!(s.answer("touched"), format!("{{{}}}", text.trim_matches('"')));
    assert_eq!(s.answer("DateTime.MaxValue"), s.answer("touched"));
    drop(s);
    let s = Stop::at("Usings", "usings", "never");
    assert_eq!(s.answer("touched"), "{System.DateTime}");
}

/// `myInts[1].GetHashCode()` on a struct that does not override it: the binder takes
/// `ValueType.GetHashCode`, whose `this` is an object, and the struct is the program's, in
/// place. Passed live where an object is taken, the runtime read its bytes as a reference and
/// the call threw `NullReferenceException` (2026-10-20, found by the slice above). C# boxes a
/// copy (`constrained.`, III.2.1), and the call is made with one: the hash is the program's
/// own for an equal value (`BoxedHash` is `KeyStruct(7)` boxed, as `Keys[0]` is).
#[test]
fn a_struct_in_place_is_boxed_where_an_object_is_taken() {
    let s = Stop::at("FuncEval", "funceval", "always");
    assert_eq!(s.answer("FuncEval.Dispatch.Keys[0].GetHashCode()"), s.answer("FuncEval.Dispatch.BoxedHash"));
    drop(s);
    let s = Stop::at("ported/VSCodeTestEvalArraysIndexers", "BREAK1", "always");
    let hash = s.answer("myInts[1].GetHashCode()");
    assert!(hash.parse::<i32>().is_ok(), "{hash}");
}

/// `linq`'s `nums.Sum()`/`Max()`/`Min()` under `always`: LINQ's `TryGetSpan` asks
/// `source.GetType() == typeof(List<int>)`, a `RuntimeType` the program holds (`GetType()`
/// made in the program) against a type handle the interpretation holds. One `RuntimeType`
/// per type, so the object is compared by the type its `m_handle` names (`type_object`);
/// until 2026-10-24 the comparison refused ("comparing an object reference with a type
/// handle"). The values are the source's: `{ 5, 3, 9, 1, 7 }`.
#[test]
fn a_program_type_is_the_handles_type_object() {
    let s = Stop::at("Linq", "linq", "always");
    assert_eq!(s.answer("nums.Sum()"), "25");
    assert_eq!(s.answer("nums.Max()"), "9");
    assert_eq!(s.answer("nums.Min()"), "1");
}


/// A member after a property whose getter computes its value (a string the interpreter
/// built, a number): `Polygonal.Kind.Length` is the length of `"polygon"`, 7 -- until
/// 2026-10-24 the chain walk returned the getter's result as the whole answer, `"polygon"`,
/// and dropped `.Length` (found by the display-fragments work). Through the binder's walk
/// too (`KindOf(...)` is a call). A member a computed value does not answer is refused,
/// never dropped.
#[test]
fn a_member_after_a_computed_property_is_read_not_dropped() {
    let s = Stop::at("FuncEval", "funceval", "always");
    assert_eq!(s.answer("FuncEval.Dispatch.Polygonal.Kind.Length"), "7");
    assert_eq!(s.answer("FuncEval.Dispatch.KindOf(FuncEval.Dispatch.Polygonal).Length"), "7");
    let e = s.eval("FuncEval.Dispatch.Polygonal.Kind.NoSuchMember").unwrap_err().to_string();
    assert!(!e.contains("polygon"), "{e}");
}

/// The same at the root of a chain: a static property whose getter computes a string,
/// then a member of it (`Computed.Length` is 5, `"abcde"`'s length), in every mode that
/// answers the getter -- never the getter's result standing in for the chain.
#[test]
fn a_member_after_a_computed_static_property_is_read_not_dropped() {
    for mode in ["never", "always"] {
        let s = Stop::at("FuncEval", "funceval", mode);
        let length = s.eval("FuncEval.StaticChains.Computed.Length").map(|v| v.value);
        assert!(!matches!(&length, Ok(v) if v.contains("abcde")), "{mode}: {length:?}");
        if mode == "always" {
            assert_eq!(length.unwrap(), "5", "{mode}");
        }
    }
}
