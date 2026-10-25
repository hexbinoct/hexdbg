//! Export the engine's `waitpid` from the adapter on Linux, so the PAL inside dbgshim and
//! mscordbi binds to it and the launched program's exit code is kept
//! (`engine/src/exitcode.rs`). Measured 2026-10-24 (linux-x64, GNU ld 2.42): rustc already
//! exports a `#[no_mangle]` item from an executable; the flag makes that a guarantee rather
//! than a toolchain default.
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo:rustc-link-arg-bins=-Wl,--export-dynamic-symbol=waitpid");
    }
}
