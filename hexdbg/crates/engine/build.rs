//! Export `waitpid` from the engine's test binaries on Linux, as `hexdbg`'s build script
//! does from the adapter: the PAL's calls bind to it (`src/exitcode.rs`).
//!
//! It reads no file and one variable, `CARGO_CFG_TARGET_OS`, which is the build's target
//! (another target is another build, in its own directory), so its only input is itself.
//! Said, because a build script that says nothing is rerun on any change in the package,
//! and its rerun recompiled the engine for an edit to a test file (measured 2026-10-31:
//! `touch tests/basics.rs` gave "Dirty engine: the precalculated components changed" and a
//! `rustc --crate-name engine src/lib.rs`).
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo:rustc-link-arg-tests=-Wl,--export-dynamic-symbol=waitpid");
    }
}
