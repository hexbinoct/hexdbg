//! `hexdbg` — a .NET debugger. This binary is the Debug Adapter Protocol front door over
//! the `engine` crate: framing, JSON, request dispatch, and nothing else (`DESIGN.md` §2).
//!
//! ```text
//! hexdbg                       DAP over stdio (the default; what launch.json spawns)
//! hexdbg --interpreter=vscode  the same, spelled the way netcoredbg's clients spell it
//! hexdbg --log FILE            append every message in and out to FILE
//! hexdbg --version
//! hexdbg mcp                   an MCP server over stdio for agents (experimental; `mcp.rs`)
//! hexdbg --launch-held ADDR TOKEN -- PROGRAM ARGS...   (internal: the terminal launcher)
//! ```

mod dap;
mod envfile;
mod mcp;
mod srcmap;
mod terminal;

fn main() {
    let mut log: Option<String> = std::env::var("HEXDBG_LOG").ok();
    let all: Vec<String> = std::env::args().skip(1).collect();
    // The launcher a `console: integratedTerminal` launch runs in the terminal (`terminal.rs`).
    if all.first().map(String::as_str) == Some("--launch-held") {
        std::process::exit(terminal::launcher(&all[1..]));
    }
    // The agent surface's front door (`ROADMAP.md` section 5): MCP, not DAP.
    if all.first().map(String::as_str) == Some("mcp") {
        std::process::exit(mcp::serve());
    }
    let mut args = all.into_iter();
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
                eprintln!("usage: hexdbg [--interpreter=vscode] [--log FILE] [--version]\n       hexdbg mcp    (an MCP server over stdio; experimental)");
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
