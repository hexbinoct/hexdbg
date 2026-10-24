//! Export `waitpid` from the engine's test binaries on Linux, as `hexdbg`'s build script
//! does from the adapter: the PAL's calls bind to it (`src/exitcode.rs`).
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo:rustc-link-arg-tests=-Wl,--export-dynamic-symbol=waitpid");
    }
}
