//! Attach by process name (2026-10-24, `engine::procs`): `dotnet Smoke.dll` answers to
//! "Smoke" (and "Smoke.dll"); one match is its pid, two are refused with both named. Run as
//! a copy named for this test process, so other checkouts' Smoke processes do not count. On
//! vscode-smoke's own debuggee, which waits for a debugger when given `attach` (built here on
//! demand, as a corpus project is: `common::built_smoke`).

mod common;

use std::process::{Child, Command, Stdio};
use std::time::Duration;

use common::built_smoke;

/// The debuggee as a copy named for this test process (`Smoke<pid>.dll`), so a Smoke another
/// checkout's smoke test runs on the same machine is not a second match.
fn copy() -> (std::path::PathBuf, String) {
    let smoke = built_smoke();
    let built = smoke.parent().unwrap();
    let name = format!("Smoke{}", std::process::id());
    let dir = std::env::temp_dir().join(format!("hexdbg-procs-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (from, to) in [("Smoke.dll", format!("{name}.dll")), ("Smoke.runtimeconfig.json", format!("{name}.runtimeconfig.json"))] {
        std::fs::copy(built.join(from), dir.join(to)).unwrap();
    }
    (dir.join(format!("{name}.dll")), name)
}

fn start(dll: &std::path::Path) -> Child {
    let dotnet = std::env::var_os("DOTNET_ROOT").map(|r| std::path::PathBuf::from(r).join("dotnet")).filter(|p| p.exists()).unwrap_or_else(|| "dotnet".into());
    Command::new(dotnet).arg(dll).arg("attach").stdout(Stdio::null()).stderr(Stdio::null()).spawn().expect("start Smoke")
}

#[test]
fn a_process_is_found_by_its_assemblys_name() {
    if cfg!(windows) {
        // Not built on Windows: the engine says so, and how to attach instead.
        let e = engine::find_process_by_name("Smoke").unwrap_err().to_string();
        assert!(e.contains("on Windows give a processId"), "{e}");
        return;
    }
    let (dll, name) = copy();
    let mut one = start(&dll);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(engine::find_process_by_name(&name).unwrap(), one.id());
    assert_eq!(engine::find_process_by_name(&format!("{name}.dll")).unwrap(), one.id());
    let mut two = start(&dll);
    std::thread::sleep(Duration::from_millis(300));
    let e = engine::find_process_by_name(&name).unwrap_err().to_string();
    assert!(e.contains("more than one") && e.contains(&one.id().to_string()) && e.contains(&two.id().to_string()), "{e}");
    let _ = one.kill();
    let _ = two.kill();
    let _ = one.wait();
    let _ = two.wait();
    let e = engine::find_process_by_name(&name).unwrap_err().to_string();
    assert!(e.contains(&format!("no process named '{name}'")), "{e}");
    let _ = std::fs::remove_dir_all(dll.parent().unwrap());
}
