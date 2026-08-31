//! Spike S0, Rust arm. Starts the debuggee, attaches with ICorDebug, breaks at IL offset 0
//! of `Debuggee.Program.Probe`, and expands the argument's object graph.
//!
//! A port of `Harness.CSharp/Program.cs` against a call sequence that is already verified
//! (`spike-s0/RUST-ARM.md`); anything that differs in the numbers is a bug in the port.
//! Same things are out of scope as the C# arm (ROADMAP 10.4): source-line breakpoints, PDB
//! line mapping, DAP, stepping, expression evaluation, launch-under-debugger.

mod callback;
mod com;
mod cordebug;
mod proc;
mod shim;
mod walker;
mod wide;

use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::channel;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use callback::{Callback, Sample, Session};
use com::{check, ComPtr};
use cordebug::{ICorDebugController, ICorDebugProcess};
use wide::to_wide;

const TARGET_MODULE: &str = "Debuggee.dll";
const TARGET_TYPE: &str = "Debuggee.Program";
const TARGET_METHOD: &str = "Probe";
const WARMUP_HITS: usize = 5;

fn main() -> std::process::ExitCode {
    match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("{e}");
            std::process::ExitCode::from(2)
        }
    }
}

fn run() -> Result<std::process::ExitCode, Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();

    // `--attach <pid>` debugs a process this harness did NOT start. Everything downstream
    // is unchanged -- the spawn path has always attached by pid through
    // DebugActiveProcess -- so the only question it answers is whether the platform lets
    // us do it to a stranger. On macOS that is the open half of ROADMAP 6.5: managed
    // debugging goes through $TMPDIR/clr-debug-pipe-<pid>-*, which is same-user file
    // permissions rather than task_for_pid, so this is expected to work with no
    // entitlement -- and expected is not measured.
    let attach_pid: Option<u32> = match args.first().map(String::as_str) {
        Some("--attach") => match args.get(1).map(|p| p.parse()) {
            Some(Ok(pid)) => Some(pid),
            _ => {
                eprintln!("usage: harness-rust --attach <pid> [max_depth]");
                return Ok(std::process::ExitCode::from(2));
            }
        },
        _ => None,
    };

    let debuggee = args.first().cloned().unwrap_or_else(default_debuggee_path);
    let depth = args.get(1).cloned().unwrap_or_else(|| "9".into());
    let iterations = args.get(2).cloned().unwrap_or_else(|| "25".into());
    let delay_ms = args.get(3).cloned().unwrap_or_else(|| "3000".into());
    let max_depth: i32 = if attach_pid.is_some() {
        args.get(2).map_or(Ok(64), |s| s.parse())?
    } else {
        args.get(4).map_or(Ok(64), |s| s.parse())?
    };

    if attach_pid.is_none() && !std::path::Path::new(&debuggee).is_file() {
        eprintln!("debuggee not found: {debuggee}");
        return Ok(std::process::ExitCode::from(2));
    }

    let Some(shim_path) = shim::locate() else {
        eprintln!("dbgshim not found. It stopped shipping in the shared runtime after");
        eprintln!(".NET 6; restore package Microsoft.Diagnostics.DbgShim.<rid>.");
        return Ok(std::process::ExitCode::from(2));
    };

    println!(
        "harness   : harness-rust {} on {}-{}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    println!("dbgshim   : {}", shim_path.display());
    if let Some(pid) = attach_pid {
        println!("attaching : running pid {pid} (not started by this harness)");
    } else {
        println!("debuggee  : {debuggee} depth={depth} iterations={iterations} delay={delay_ms}ms");
    }
    println!("max depth : {max_depth}");
    println!();

    let shim = shim::DbgShim::load(&shim_path)?;

    // Only the spawn path owns a child to clean up. Killing a process we merely attached
    // to would be the wrong thing on every axis: it is not ours, and a debugger that
    // takes its target down on the way out is a bug, not a tidy-up.
    let mut child = match attach_pid {
        Some(_) => None,
        None => Some(
            Command::new(&debuggee)
                .args([&depth, &iterations, &delay_ms])
                .stdout(Stdio::inherit())
                .spawn()?,
        ),
    };
    let pid = match (&child, attach_pid) {
        (Some(c), _) => {
            let pid = c.id();
            println!("started pid {pid}");
            pid
        }
        (None, Some(pid)) => pid,
        (None, None) => unreachable!("no child and no --attach pid"),
    };

    let Some(coreclr) = proc::wait_for_coreclr(pid, Duration::from_secs(20)) else {
        eprintln!("coreclr never loaded in the debuggee");
        if let Some(c) = child.as_mut() {
            let _ = c.kill();
        }
        return Ok(std::process::ExitCode::from(3));
    };
    println!("coreclr   : {coreclr}");

    let version = shim.create_version_string_from_module(pid, &coreclr)?;
    println!("version   : {}", shim::version_to_string(&version));

    let cordebug = shim.create_debugging_interface(&version)?;
    unsafe {
        check((cordebug.vtbl().Initialize)(cordebug.as_raw()), "ICorDebug::Initialize")?;
    }

    // The pump. Continue never happens on the callback thread (RUST-ARM.md 1a).
    let (tx, rx) = channel::<ComPtr<ICorDebugController>>();
    let pump = std::thread::Builder::new().name("continue-pump".into()).spawn(move || {
        for controller in rx {
            unsafe {
                if let Err(e) =
                    check((controller.vtbl().Continue)(controller.as_raw(), 0), "Continue")
                {
                    eprintln!("continue failed: {e}");
                }
            }
        }
    })?;

    let session = Arc::new(Session {
        max_depth,
        target_module: TARGET_MODULE.to_string(),
        target_type: to_wide(TARGET_TYPE),
        target_method: to_wide(TARGET_METHOD),
        warmup_hits: WARMUP_HITS,
        continue_tx: Mutex::new(tx),
        samples: Mutex::new(Vec::new()),
        breakpoint_set: AtomicBool::new(false),
        breakpoint: Mutex::new(None),
        finished: Mutex::new(false),
        finished_cv: Condvar::new(),
    });

    // Rooted for the whole attach: this is the Rust counterpart of the C# arm's rule that
    // the COM wrappers must not be collected, or the debugger silently detaches.
    let callback = Callback::new(Arc::clone(&session));
    unsafe {
        check(
            (cordebug.vtbl().SetManagedHandler)(cordebug.as_raw(), Callback::as_interface(callback)),
            "ICorDebug::SetManagedHandler",
        )?;
    }

    let process = unsafe {
        let mut raw = std::ptr::null_mut();
        check(
            (cordebug.vtbl().DebugActiveProcess)(cordebug.as_raw(), pid, 0, &mut raw),
            "ICorDebug::DebugActiveProcess",
        )?;
        ComPtr::<ICorDebugProcess>::from_raw(raw)?
    };
    println!("attached to pid {pid}");

    let timed_out = {
        let (guard, result) = session
            .finished_cv
            .wait_timeout_while(
                session.finished.lock().unwrap(),
                Duration::from_secs(180),
                |finished| !*finished,
            )
            .unwrap();
        drop(guard);
        result.timed_out()
    };

    if timed_out {
        eprintln!("timed out");
        if let Some(c) = child.as_mut() {
            let _ = c.kill();
        }
    }
    if let Some(c) = child.as_mut() {
        let _ = c.wait();
    }

    let samples = session.samples.lock().unwrap();
    let exit = report(&samples, timed_out);

    // Tear the attach down in order: drop the queue so the pump can finish, then the COM
    // references, then our own reference on the callback.
    drop(process);
    drop(session.continue_tx.lock().unwrap());
    drop(samples);
    drop(pump);

    Ok(exit)
}

fn report(samples: &[Sample], timed_out: bool) -> std::process::ExitCode {
    println!();
    if samples.is_empty() {
        eprintln!("no samples collected");
        return std::process::ExitCode::from(3);
    }

    let mut measured: Vec<f64> = samples.iter().skip(WARMUP_HITS).map(|s| s.ms).collect();
    if measured.is_empty() {
        measured = samples.iter().map(|s| s.ms).collect();
    }
    measured.sort_by(|a, b| a.partial_cmp(b).unwrap());

    let median = measured[measured.len() / 2];
    let p95 = measured[usize::min(measured.len() - 1, (measured.len() as f64 * 0.95) as usize)];
    let checksums: Vec<i64> = {
        let mut c: Vec<i64> = samples.iter().map(|s| s.result.checksum).collect();
        c.sort_unstable();
        c.dedup();
        c
    };
    let any_failures = samples.iter().any(|s| s.result.failures > 0);
    let peak_rss = proc::peak_working_set_bytes() as f64 / 1024.0 / 1024.0;

    println!("============================= S0 / Rust arm =============================");
    println!("samples        : {} measured ({WARMUP_HITS} warmup discarded)", measured.len());
    println!("median         : {median:.1} ms");
    println!("p95            : {p95:.1} ms");
    println!("min / max      : {:.1} / {:.1} ms", measured[0], measured[measured.len() - 1]);
    println!("peak RSS       : {peak_rss:.1} MB");
    println!("graph          : {}", samples[0].result);
    println!(
        "checksum stable: {}",
        if checksums.len() == 1 {
            "yes".to_string()
        } else {
            format!("NO — {} distinct values", checksums.len())
        }
    );
    if any_failures {
        println!("WARNING        : field reads failed — measurement invalid (ROADMAP 10.6.3)");
    }
    println!("========================================================================");

    if timed_out || any_failures {
        std::process::ExitCode::from(1)
    } else {
        std::process::ExitCode::SUCCESS
    }
}

fn default_debuggee_path() -> String {
    // target/<profile>/harness-rust.exe -> spike-s0/src/Debuggee/bin/Debug/net10.0
    let root = std::env::current_exe()
        .ok()
        .and_then(|p| p.ancestors().nth(4).map(|p| p.to_path_buf()))
        .unwrap_or_default();
    root.join("Debuggee")
        .join("bin")
        .join("Debug")
        .join("net10.0")
        .join("Debuggee.exe")
        .to_string_lossy()
        .into_owned()
}
