//! `hexdbg` — a .NET debugger. This binary is the Debug Adapter Protocol front door over
//! the `engine` crate: framing, JSON, request dispatch, and nothing else (`DESIGN.md` §2).
//!
//! ```text
//! hexdbg                       DAP over stdio (the default; what launch.json spawns)
//! hexdbg --interpreter=vscode  the same, spelled the way netcoredbg's clients spell it
//! hexdbg --log FILE            append every message in and out to FILE
//! hexdbg --version
//! ```

mod dap;

fn main() {
    let mut log: Option<String> = std::env::var("HEXDBG_LOG").ok();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--version" | "-V" => {
                println!("hexdbg {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--interpreter=vscode" | "--interpreter=dap" => {}
            "--log" => log = args.next(),
            other if other.starts_with("--log=") => log = Some(other["--log=".len()..].to_string()),
            "--help" | "-h" => {
                eprintln!("usage: hexdbg [--interpreter=vscode] [--log FILE] [--version]");
                return;
            }
            other => {
                eprintln!("hexdbg: unknown argument {other}");
                std::process::exit(2);
            }
        }
    }
    let code = dap::serve(log.as_deref());
    std::process::exit(code);
}
