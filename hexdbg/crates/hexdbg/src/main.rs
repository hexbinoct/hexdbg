//! `hexdbg` — a .NET debugger. This binary is the Debug Adapter Protocol front door over
//! the `engine` crate: framing, JSON, request dispatch, and nothing else (`DESIGN.md` §2).
//!
//! ```text
//! hexdbg                       DAP over stdio (the default; what launch.json spawns)
//! hexdbg --interpreter=vscode  the same, spelled the way netcoredbg's clients spell it
//! hexdbg --server[=PORT]       DAP over TCP on 127.0.0.1 (default 4711), one session at a time
//! hexdbg --log FILE            append every message in and out to FILE
//! hexdbg --version
//! hexdbg mcp                   an MCP server over stdio for agents (experimental; `mcp.rs`)
//! hexdbg --launch-held ADDR TOKEN -- PROGRAM ARGS...   (internal: the terminal launcher)
//! hexdbg --watchdog PID IDENTITY                       (internal: `watchdog.rs`)
//! ```

mod children;
mod dap;
mod envfile;
mod mcp;
mod nodebug;
mod settings;
mod srcmap;
mod terminal;
mod watchdog;

fn main() {
    let mut log: Option<String> = std::env::var("HEXDBG_LOG").ok();
    let mut server: Option<u16> = None;
    let all: Vec<String> = std::env::args().skip(1).collect();
    // The launcher a `console: integratedTerminal` launch runs in the terminal (`terminal.rs`).
    if all.first().map(String::as_str) == Some("--launch-held") {
        std::process::exit(terminal::launcher(&all[1..]));
    }
    // The process that ends a launched program if its adapter is killed (`watchdog.rs`).
    if all.first().map(String::as_str) == Some("--watchdog") {
        std::process::exit(watchdog::run(&all[1..]));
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
            "--server" => server = Some(4711),
            other if other.starts_with("--server=") => match other["--server=".len()..].parse() {
                Ok(port) => server = Some(port),
                Err(_) => {
                    eprintln!("hexdbg: --server takes a port number, not {}", &other["--server=".len()..]);
                    std::process::exit(2);
                }
            },
            "--log" => log = args.next(),
            other if other.starts_with("--log=") => log = Some(other["--log=".len()..].to_string()),
            "--help" | "-h" => {
                eprintln!("usage: hexdbg [--interpreter=vscode] [--server[=PORT]] [--log FILE] [--version]\n       hexdbg mcp    (an MCP server over stdio; experimental)");
                return;
            }
            other => {
                eprintln!("hexdbg: unknown argument {other}");
                std::process::exit(2);
            }
        }
    }
    // A signal to end is a hangup: the session ends as `disconnect` would end it (`dap.rs`).
    #[cfg(unix)]
    if let Err(e) = engine::lifeline::on_termination_signals(dap::on_signal) {
        eprintln!("hexdbg: no handler for SIGTERM/SIGINT/SIGHUP ({e}); a signal ends this process without ending its session");
    }
    let code = match server {
        Some(port) => dap::serve_tcp(port, log.as_deref()),
        None => dap::serve(log.as_deref()),
    };
    std::process::exit(code);
}
