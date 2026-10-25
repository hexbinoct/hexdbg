//! DAP `completions` (2026-10-24, `completions.rs`): what a watch or the console completes at
//! the cursor, read without running anything in the program. On `corpus/Linq` at `linq`.

mod common;

use std::sync::mpsc::Receiver;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use common::{built, marker_line, repo_root, wait_stopped};
use engine::{CompletionItem, DebugEvent, Engine, FuncEvalOverrides, LaunchConfig, LineBreakpoint, Reply, Request};

/// One debuggee at a time (`gates.rs`, 2026-09-25).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct Stop {
    engine: Engine,
    _events: Receiver<DebugEvent>,
    frame_id: u32,
    _one: MutexGuard<'static, ()>,
}

impl Stop {
    fn at(mode: &str) -> Stop {
        let one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dll = built("Linq");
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
        let source = repo_root().join("difftest/corpus/Linq/Program.cs");
        let breakpoint = LineBreakpoint { line: marker_line(&source, "linq"), ..Default::default() };
        engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![breakpoint] }).unwrap();
        engine.request(Request::ConfigurationDone).unwrap();
        let (_, thread_id) = wait_stopped(&events, Duration::from_secs(60));
        let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
        Stop { engine, _events: events, frame_id: frames[0].id, _one: one }
    }

    /// Complete `text` with the cursor at its end.
    fn complete(&self, text: &str) -> Vec<CompletionItem> {
        let column = text.chars().count() + 1;
        match self.engine.request(Request::Completions { frame_id: Some(self.frame_id), text: text.into(), column }) {
            Ok(Reply::Completions(items)) => items,
            other => panic!("{text}: {other:?}"),
        }
    }

    fn labels(&self, text: &str) -> Vec<String> {
        self.complete(text).into_iter().map(|c| c.label).collect()
    }
}

impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.engine.request(Request::Disconnect { terminate: true });
    }
}

/// A local by its prefix; a list's members after `people.` (a property, a method; no
/// accessor, no compiler-generated name); an element's members through a positional index;
/// a type's statics after its full name. Each item replaces the identifier being typed.
#[test]
fn completions_offer_what_the_cursor_can_name() {
    let s = Stop::at("always");
    let items = s.complete("peo");
    let people = items.iter().find(|c| c.label == "people").expect("people");
    assert_eq!((people.kind, people.start, people.length), ("variable", 0, 3));

    let members = s.complete("people.Co");
    assert!(members.iter().any(|c| c.label == "Count" && c.kind == "property"), "{members:?}");
    assert!(members.iter().any(|c| c.label == "Contains" && c.kind == "method"), "{members:?}");
    assert!(members.iter().all(|c| c.label.to_lowercase().starts_with("co")), "{members:?}");
    assert!(members.iter().all(|c| c.start == 7 && c.length == 2), "{members:?}");
    let all = s.labels("people.");
    assert!(all.iter().all(|l| !l.starts_with("get_") && !l.contains('<')), "{all:?}");
    assert!(all.contains(&"Add".to_string()), "{all:?}");

    assert!(s.labels("people[1].Na").contains(&"Name".to_string()));
    let statics = s.labels("System.Math.Ma");
    assert!(statics.contains(&"Max".to_string()) && statics.contains(&"MaxMagnitude".to_string()), "{statics:?}");
    assert!(s.labels("nosuchthing.").is_empty());
}

/// Nothing runs in the program to complete: under `never` the same names come back; a
/// receiver the interpreter answers alone completes (`List.Find` with a lambda, read, no
/// call), and one that would need a call made (`nums.Sum()`'s `GetType()` placeholder)
/// completes nothing.
#[test]
fn completions_run_nothing() {
    let s = Stop::at("never");
    assert!(s.labels("people.Co").contains(&"Count".to_string()));
    assert!(s.labels("people.Find(p => p.Age > 1).").contains(&"Name".to_string()));
    assert!(s.labels("nums.Sum().").is_empty());
}
