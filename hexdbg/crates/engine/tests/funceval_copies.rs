//! A struct copy the evaluation holds, shown read-only (decided by the user 2026-10-24, as
//! Visual Studio shows a func-eval's struct result): `byName["unit"]` is a `Point` the
//! interpreted indexer `ldobj`'d out of an entry -- no live value exists for it, since the
//! program holds no such copy. It is shown by its type's presentation and expands to its
//! fields; a field of it is read through it; a write into it is refused with C#'s CS1612
//! (what Visual Studio answers), and nothing is made in the program for it. Also: a getter
//! that returns an enum is shown by name (until then "not rendered yet").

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

    fn expand(&self, reference: u32) -> Vec<Variable> {
        assert_ne!(reference, 0, "nothing to expand");
        match self.engine.request(Request::Variables { reference, start: 0, count: None }).unwrap() {
            Reply::Variables(v) => v,
            other => panic!("unexpected reply {other:?}"),
        }
    }
}

impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.engine.request(Request::Disconnect { terminate: true });
    }
}

const CS1612: &str = "Cannot modify the return value of 'byName[\"unit\"]' because it is not a variable";

/// `views`' `byName["unit"]` under `always` (the lookup hashes the key with a call): the
/// `Point` copy shown by its `[DebuggerDisplay("({X}, {Y})")]` -- sharpdbg's text --
/// typed `Views.Point`, expanding to `X` and `Y` (auto-properties, under their own names).
#[test]
fn a_struct_copy_is_shown_with_its_fields() {
    let s = Stop::at("Views", "views", "always");
    let v = s.eval("byName[\"unit\"]").unwrap();
    assert_eq!((v.value.as_str(), v.type_name.as_str(), v.lazy), ("(1, 1)", "Views.Point", false));
    let fields = s.expand(v.reference);
    let shown: Vec<(&str, &str)> = fields.iter().map(|f| (f.name.as_str(), f.value.as_str())).collect();
    assert_eq!(shown, vec![("X", "1"), ("Y", "1")]);
    assert_eq!(s.eval("byName[\"unit\"].X").unwrap().value, "1");
    assert_eq!(s.eval("byName[\"origin\"]").unwrap().value, "(0, 0)");
}

/// A write into the copy, both ways a client makes one, is C#'s CS1612, and the copy -- and
/// the program's own entry -- read back unchanged.
#[test]
fn a_write_into_a_struct_copy_is_cs1612() {
    let s = Stop::at("Views", "views", "always");
    let e = match s.engine.request(Request::SetExpression { expression: "byName[\"unit\"].X".into(), value: "5".into(), frame_id: Some(s.frame_id) }) {
        Err(e) => e.to_string(),
        Ok(other) => panic!("the write went through: {other:?}"),
    };
    assert_eq!(e, CS1612);
    let v = s.eval("byName[\"unit\"]").unwrap();
    let e = match s.engine.request(Request::SetVariable { reference: v.reference, name: "X".into(), value: "5".into() }) {
        Err(e) => e.to_string(),
        Ok(other) => panic!("the write went through: {other:?}"),
    };
    assert_eq!(e, CS1612);
    assert_eq!(s.eval("byName[\"unit\"].X").unwrap().value, "1");
}

fn row<'a>(rows: &'a [Variable], name: &str) -> &'a Variable {
    rows.iter().find(|r| r.name == name).unwrap_or_else(|| panic!("no row '{name}' in {:?}", rows.iter().map(|r| &r.name).collect::<Vec<_>>()))
}

fn shown(rows: &[Variable]) -> Vec<(&str, &str)> {
    rows.iter().map(|r| (r.name.as_str(), r.value.as_str())).collect()
}

/// A copy's properties, beside its fields (2026-10-24): `Copies.Prices["tea"]` is a `Money`
/// the interpreted indexer copied out of an entry. Its `ToString` override is its
/// presentation, interpreted against the copy (`{3 EUR}`); its expansion lists `Doubled`,
/// whose getter is interpreted against the copy, and `Locked`, whose getter takes a lock the
/// interpreter will not take alone -- made in the program under `always`, the copy boxed as
/// its receiver (step 5's box). A write to a property row is CS1612, as a field row's is.
#[test]
fn a_copys_properties_run_against_the_copy() {
    let s = Stop::at("FuncEval", "funceval", "always");
    let v = s.eval("Copies.Prices[\"tea\"]").unwrap();
    assert_eq!((v.value.as_str(), v.type_name.as_str(), v.named), ("{3 EUR}", "FuncEval.Money", Some(4)));
    let rows = s.expand(v.reference);
    assert_eq!(shown(&rows), vec![("Amount", "3"), ("Currency", "\"EUR\""), ("Doubled", "6"), ("Locked", "103")]);
    assert_eq!(s.eval("Copies.Prices[\"tea\"].Doubled").unwrap().value, "6");
    assert_eq!(s.eval("Copies.Prices[\"tea\"].Locked").unwrap().value, "103");
    let e = match s.engine.request(Request::SetVariable { reference: v.reference, name: "Doubled".into(), value: "5".into() }) {
        Err(e) => e.to_string(),
        Ok(other) => panic!("the write went through: {other:?}"),
    };
    assert_eq!(e, "Cannot modify the return value of 'Copies.Prices[\"tea\"]' because it is not a variable");
}

/// A copy as a call's receiver (its own methods, its indexer, `ToString`, and a method a
/// reference type declares, `ValueType.GetHashCode`, made in the program on a box of it) and
/// as an argument; as an operand it is what a struct the program holds is (its operators
/// bound as a live struct's are; `Money` declares none, so `==` is CS0019 for both).
#[test]
fn a_copy_is_a_receiver_and_an_argument() {
    let s = Stop::at("FuncEval", "funceval", "always");
    let plus = s.eval("Copies.Prices[\"tea\"].Plus(2)").unwrap();
    assert_eq!((plus.value.as_str(), plus.type_name.as_str()), ("{5 EUR}", "FuncEval.Money"));
    assert_eq!(row(&s.expand(plus.reference), "Amount").value, "5");
    assert_eq!(s.eval("Copies.Prices[\"tea\"].Plus(2).Doubled").unwrap().value, "10");
    assert_eq!(s.eval("Copies.Prices[\"tea\"][4]").unwrap().value, "12");
    assert_eq!(s.eval("Copies.Prices[\"tea\"].ToString()").unwrap().value, "\"3 EUR\"");
    let hash = s.eval("Copies.Prices[\"tea\"].GetHashCode()").unwrap();
    assert_eq!(hash.type_name, "int");
    assert!(hash.value.parse::<i32>().is_ok(), "{}", hash.value);
    assert_eq!(s.eval("Copies.Prices[\"tea\"].GetHashCode()").unwrap().value, hash.value);
    assert_eq!(s.eval("Copies.Total(Copies.Prices[\"tea\"], Copies.Prices[\"cake\"])").unwrap().value, "8");
    // As an operand, what a struct the program holds is: neither type declares `==`, so both
    // are C#'s CS0019, each naming its own type (user-defined operators, 2026-10-24).
    let copy = s.eval("Copies.Prices[\"tea\"] == Copies.Prices[\"cake\"]").unwrap_err().to_string();
    let live = s.eval("Fragments.Sample.Pair == Fragments.Sample.Pair").unwrap_err().to_string();
    assert_eq!(copy, "Operator '==' cannot be applied to operands of type 'FuncEval.Money' and 'FuncEval.Money'");
    assert_eq!(live.replace("FuncEval.Pair", "FuncEval.Money"), copy);
}

/// A copy listed implicitly (`Wallet.Cash`, a property whose getter reads a struct field)
/// follows the mode as a struct the program holds does: under `onRequest` its `ToString` is
/// interpreted alone and shown, `Doubled` is interpreted, and `Locked`, which needs a call, is
/// offered by name -- its expansion makes it; under `always` made; under `never` nothing runs:
/// `{FuncEval.Money}`, and `Locked` says why it is not read.
#[test]
fn a_copys_rows_follow_the_mode() {
    for (mode, text, locked) in [("onRequest", "{7 EUR}", None), ("always", "{7 EUR}", Some("107")), ("never", "{FuncEval.Money}", None)] {
        let s = Stop::at("FuncEval", "funceval", mode);
        let purse = s.eval("Copies.Purse").unwrap();
        let cash = row(&s.expand(purse.reference), "Cash").clone();
        assert_eq!((cash.value.as_str(), cash.type_name.as_str(), cash.lazy), (text, "FuncEval.Money", false), "{mode}");
        let rows = s.expand(cash.reference);
        assert_eq!(row(&rows, "Doubled").value, "14", "{mode}");
        let l = row(&rows, "Locked");
        match (mode, locked) {
            (_, Some(value)) => assert_eq!((l.value.as_str(), l.lazy), (value, false), "{mode}"),
            ("onRequest", None) => {
                assert!(l.lazy && l.value.contains("'FuncEval.Money.get_Locked'"), "{mode}: {}", l.value);
                assert_eq!(s.expand(l.reference)[0].value, "107");
            }
            _ => assert!(!l.lazy && l.value.starts_with("<unavailable: "), "{mode}: {}", l.value),
        }
    }
}

/// `views`' `SortedSet<KeyValuePair<string, int>>.Min` under `onRequest`: a copy whose
/// presentation is `KeyValuePair`'s `ToString`, which needs a call -- offered by name, as a
/// struct the program holds is. The offer's expansion makes it with the copy boxed (`{[a, 1]}`)
/// and the copy expands to its fields and its properties, netcoredbg's four rows. The row is
/// read again by its name through `SortedSet<T>`, a generic base of the `TreeSet<T>` it was
/// listed on (`getter::read_row`): until then "does not contain a field named 'Min'". Since
/// 2026-10-24 both the dictionary and its tree are walked views, so the row is two `Raw View`s
/// down; the path through them is the same object's, which is what the row is read again by.
#[test]
fn a_copy_listed_under_a_generic_base_expands() {
    let s = Stop::at("Views", "views", "onRequest");
    let sorted = s.eval("sorted").unwrap();
    let raw = row(&s.expand(sorted.reference), "Raw View").clone();
    let set = row(&s.expand(raw.reference), "_set").clone();
    let raw = row(&s.expand(set.reference), "Raw View").clone();
    let min = row(&s.expand(raw.reference), "Min").clone();
    // The offer named `KeyValuePair`2.ToString` until 2026-11-13: `PairToString` builds its
    // text in a `stackalloc char[64]`, where the interpreter stopped, and the whole
    // `ToString` was the nearest call to make. The `stackalloc` runs now, and the first thing
    // the interpretation cannot answer is the `Span<char>(void*, int)` constructor's
    // `RuntimeHelpers.IsReferenceOrContainsReferences<char>()` -- a JIT placeholder with no
    // arguments, offered itself. Its expansion still ends in the same text.
    assert!(min.lazy && min.value.contains("'System.Runtime.CompilerServices.RuntimeHelpers.IsReferenceOrContainsReferences'"), "{}", min.value);
    let made = s.expand(min.reference).remove(0);
    assert_eq!((made.value.as_str(), made.type_name.as_str()), ("{[a, 1]}", "System.Collections.Generic.KeyValuePair<string, int>"));
    assert_eq!(shown(&s.expand(made.reference)), vec![("key", "\"a\""), ("value", "1"), ("Key", "\"a\""), ("Value", "1")]);
}

/// `graphs`' `System.IRuntimeMethodInfo.Value`, a `RuntimeMethodHandleInternal` copy, expands
/// as the struct does when the program holds it: its field, its property, and its type's
/// `Static members` (the static property `EmptyHandle`) -- netcoredbg's three.
#[test]
fn a_copys_type_statics_are_offered() {
    let s = Stop::at("Graphs", "caught", "always");
    let site = s.eval("error.TargetSite").unwrap();
    let handle = row(&s.expand(site.reference), "System.IRuntimeMethodInfo.Value").clone();
    assert_eq!(handle.named, Some(3));
    let rows = s.expand(handle.reference);
    assert_eq!(rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), vec!["m_handle", "Value", "Static members"]);
    assert_eq!(row(&rows, "Value").value, row(&rows, "m_handle").value);
}

/// A getter that returns an enum is shown by name, as a field of that enum is: under a
/// `RuntimeMethodInfo` (`graphs`' `TargetSite`), `MemberType` and `BindingFlags`, which
/// were "its value is of type '...', which is not rendered yet".
#[test]
fn an_enum_a_getter_returns_is_shown_by_name() {
    let s = Stop::at("Graphs", "caught", "always");
    assert_eq!(s.eval("error.TargetSite.MemberType").unwrap().value, "Method");
    assert_eq!(s.eval("error.TargetSite.BindingFlags").unwrap().value, s.eval("error.TargetSite.m_bindingFlags").unwrap().value);
}
