//! The runtime's own images, as shipped on this machine. On Windows a ReadyToRun CoreLib
//! carries two CodeView entries -- the native image's `System.Private.CoreLib.ni.pdb` (a
//! Windows PDB) first, then the IL's portable PDB -- and `PeFile::codeview` once took the
//! first, so CoreLib's symbols were never looked for and a PDB beside it never matched
//! (found 2026-11-13 by `symbol_server.rs` on win-x64). On Linux and macOS the image has one
//! entry and this holds trivially.
//!
//! Fails rather than skips when `dotnet` or a .NET 10 runtime is missing (`CLAUDE.md`).

use std::path::PathBuf;
use std::process::Command;

/// The newest `Microsoft.NETCore.App` 10.x on this machine, by `dotnet --list-runtimes`.
fn shared_framework() -> PathBuf {
    let out = Command::new("dotnet").arg("--list-runtimes").output().expect("dotnet on PATH");
    let text = String::from_utf8_lossy(&out.stdout);
    // `Microsoft.NETCore.App 10.0.1 [C:\Program Files\dotnet\shared\Microsoft.NETCore.App]`
    let mut found: Vec<(Vec<u32>, PathBuf)> = text
        .lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("Microsoft.NETCore.App ")?;
            let (version, dir) = rest.split_once(" [")?;
            let numbers: Vec<u32> = version.split(['.', '-']).take(3).map(|n| n.parse().unwrap_or(0)).collect();
            (numbers.first() == Some(&10)).then(|| (numbers, PathBuf::from(dir.trim_end_matches(']')).join(version)))
        })
        .collect();
    found.sort();
    found.pop().map(|(_, dir)| dir).unwrap_or_else(|| panic!("no .NET 10 runtime in:\n{text}"))
}

#[test]
fn corelib_names_its_portable_pdb() {
    let corelib = shared_framework().join("System.Private.CoreLib.dll");
    let image = std::fs::read(&corelib).unwrap_or_else(|e| panic!("{}: {e}", corelib.display()));
    let cv = ppdb::pe::PeFile::parse(&image).unwrap().codeview().expect("CoreLib has a CodeView entry");
    assert!(cv.portable, "{cv:?}");
    assert!(cv.path.ends_with("System.Private.CoreLib.pdb"), "{cv:?}");
}
