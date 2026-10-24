//! Attach by process name (2026-10-24, `engine::procs`): `dotnet Smoke.dll` answers to
//! "Smoke" (and "Smoke.dll"); one match is its pid, two are refused with both named. On
//! vscode-smoke's own debuggee, which waits for a debugger when given `attach` (built by
//! `npm test`'s pretest, or `dotnet build vscode-smoke/debuggee`).

mod common;

use std::process::{Child, Command, Stdio};
use std::time::Duration;

use common::repo_root;

fn start() -> Child {
    let dll = repo_root().join("vscode-smoke/debuggee/bin/Debug/net10.0/Smoke.dll");
    assert!(dll.exists(), "build vscode-smoke/debuggee first: {}", dll.display());
    let dotnet = std::env::var_os("DOTNET_ROOT").map(|r| std::path::PathBuf::from(r).join("dotnet")).filter(|p| p.exists()).unwrap_or_else(|| "dotnet".into());
    Command::new(dotnet).arg(&dll).arg("attach").stdout(Stdio::null()).stderr(Stdio::null()).spawn().expect("start Smoke")
}

#[test]
fn a_process_is_found_by_its_assemblys_name() {
    let mut one = start();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(engine::find_process_by_name("Smoke").unwrap(), one.id());
    assert_eq!(engine::find_process_by_name("Smoke.dll").unwrap(), one.id());
    let mut two = start();
    std::thread::sleep(Duration::from_millis(300));
    let e = engine::find_process_by_name("Smoke").unwrap_err().to_string();
    assert!(e.contains("more than one") && e.contains(&one.id().to_string()) && e.contains(&two.id().to_string()), "{e}");
    let _ = one.kill();
    let _ = two.kill();
    let _ = one.wait();
    let _ = two.wait();
    let e = engine::find_process_by_name("Smoke").unwrap_err().to_string();
    assert!(e.contains("no process named 'Smoke'"), "{e}");
}
