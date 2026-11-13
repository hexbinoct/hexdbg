//! Building the .NET programs the live tests run: a `difftest/corpus` project, or
//! vscode-smoke's debuggee, built on demand and only when missing or older than its source.
//!
//! Shared by the engine's live tests (`common`) and the adapter's (`crates/hexdbg/tests`,
//! through `#[path]`), because the lock below only works if every builder takes it.
//! `difftest/run.py` takes the same lock around its builds (`run.corpus_build_lock`), so the
//! harness can run beside `cargo test`.
//!
//! Every check-and-build holds one lock file across processes (`File::lock`: `flock` on Unix,
//! `LockFileEx` on Windows), not a mutex: cargo runs each test file as its own process, the
//! threads of one file build the same project at once, and two `cargo test`s of one checkout
//! (`-p engine` beside `-p hexdbg`) share the corpus. Unlocked, two `dotnet build`s of one
//! project write the same `obj/` and `bin/` together and one fails ("Returns.deps.json being
//! used by another process"), or a test that finds the dll already written launches it while
//! the other build is still writing its `.deps.json` and `.runtimeconfig.json` beside it.
//! One lock for all of them, not one per project: `Children/Parent` builds `Children/Child`
//! through its project reference. A build already done costs a `stat` under the lock.

#![allow(dead_code)]

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// How long one `dotnet build` of a test program may take: a cold build of a corpus project
/// is seconds, several times that on a loaded box with a cold NuGet cache.
const BUILD_TIMEOUT: Duration = Duration::from_secs(600);

/// The repository's root, from the crate this file is compiled into (`crates/<name>`).
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(3).unwrap().to_path_buf()
}

/// Held while a .NET build is checked and made; released on drop (the file is closed).
pub struct BuildLock {
    _file: File,
}

/// Wait for, and take, the lock every test-side .NET build holds.
pub fn build_lock() -> BuildLock {
    let path = repo_root().join("difftest").join("corpus").join(".build.lock");
    let file = File::options().create(true).truncate(false).write(true).open(&path).unwrap_or_else(|e| panic!("open {}: {e}", path.display()));
    file.lock().unwrap_or_else(|e| panic!("lock {}: {e}", path.display()));
    BuildLock { _file: file }
}

/// A corpus project (`difftest/corpus/<project>`) built for net10.0, Debug: its dll.
/// `project` may be a path under the corpus (`ported/VSCodeTestEvaluate`); the assembly is
/// named for its last segment.
pub fn built(project: &str) -> PathBuf {
    built_for(project, "net10.0")
}

/// [`built`] for another of the corpus's frameworks (`net9.0`).
pub fn built_for(project: &str, framework: &str) -> PathBuf {
    let dir = repo_root().join("difftest").join("corpus").join(project);
    let name = dir.file_name().unwrap().to_string_lossy().into_owned();
    built_in(&dir, &name, framework)
}

/// vscode-smoke's own debuggee (`vscode-smoke/debuggee`, assembly `Smoke`), built as `npm
/// test`'s pretest builds it: its dll.
pub fn built_smoke() -> PathBuf {
    built_in(&repo_root().join("vscode-smoke").join("debuggee"), "Smoke", "net10.0")
}

/// The project in `dir`, whose assembly is `name`, built for `framework`, Debug, if its dll is
/// missing or older than any of its sources; under [`build_lock`].
pub fn built_in(dir: &Path, name: &str, framework: &str) -> PathBuf {
    let dll = dir.join("bin").join("Debug").join(framework).join(format!("{name}.dll"));
    let _lock = build_lock();
    // A dll older than its source is a stale build from before a pull, and a breakpoint
    // set from the current source then lands on a line the old PDB does not have (the Mac,
    // 2026-09-25: "No symbols have been loaded for this document yet" at `verified`).
    // Its newest source: every `.cs` beside the project file, not `Program.cs` alone (a project
    // of several files -- `Extensions/Params.cs`, 2026-11-13 -- ran a dll without the edit).
    let modified = |path: &Path| std::fs::metadata(path).and_then(|m| m.modified()).ok();
    let newest_source = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "cs"))
        .filter_map(|path| modified(&path))
        .max();
    let stale = match (modified(&dll), newest_source) {
        (Some(built), Some(edited)) => edited > built,
        _ => true,
    };
    if !dll.is_file() || stale {
        let mut build = Command::new("dotnet")
            .args(["build", "-f", framework, "-c", "Debug", "-v", "q", "--nologo"])
            .arg(dir)
            .spawn()
            .expect("dotnet must be installed to build the corpus");
        // Bounded: every other build in every test process waits on this one's lock, so a
        // build that never finishes would otherwise hang the whole run, silently.
        let deadline = Instant::now() + BUILD_TIMEOUT;
        let status = loop {
            if let Some(status) = build.try_wait().expect("wait for dotnet build") {
                break status;
            }
            if Instant::now() > deadline {
                let _ = build.kill();
                let _ = build.wait();
                panic!("dotnet build of {} did not finish within {BUILD_TIMEOUT:?}", dir.display());
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        assert!(status.success(), "dotnet build failed for {}", dir.display());
    }
    assert!(dll.is_file(), "built but no dll at {}", dll.display());
    dll
}
