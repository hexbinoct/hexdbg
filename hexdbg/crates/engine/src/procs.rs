//! Attach by process name (2026-10-24): DAP's `attach` with a `processName` instead of a
//! `processId`, as VS Code's C# configurations allow. A .NET program runs either under its
//! own apphost (`Smoke`) or as `dotnet Smoke.dll`, so a process answers to its executable's
//! name and, when that executable is `dotnet`, to the stem of the assembly it was given --
//! the name a user knows the program by. Exactly one match attaches; none or several is
//! refused with what was found, never a guess.
//!
//! Linux reads `/proc/<pid>/cmdline`; macOS asks `ps`. Windows is not built: there the apphost
//! is the usual shape and its pid is one `tasklist` away, so a `processId` is asked for.

use crate::{Error, Result};

/// The name a command line answers to: its executable's file name, or under `dotnet` the
/// assembly's, without `.exe`/`.dll`.
pub(crate) fn names_of(args: &[String]) -> Vec<String> {
    let stem = |path: &str| {
        let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
        file.strip_suffix(".exe").or_else(|| file.strip_suffix(".dll")).unwrap_or(file).to_string()
    };
    let Some(exe) = args.first() else { return Vec::new() };
    let mut names = vec![stem(exe)];
    if names[0] == "dotnet" {
        // `dotnet [exec] [--options value...] App.dll`: the first argument that is an assembly.
        if let Some(dll) = args.iter().skip(1).find(|a| a.ends_with(".dll")) {
            names.push(stem(dll));
        }
    }
    names
}

/// The one process named `name` (`Smoke`, `Smoke.dll` or `Smoke.exe` alike), other than
/// this one.
pub fn find_process_by_name(name: &str) -> Result<u32> {
    let wanted = name.trim();
    let wanted = wanted.strip_suffix(".exe").or_else(|| wanted.strip_suffix(".dll")).unwrap_or(wanted);
    let own = std::process::id();
    let found: Vec<(u32, String)> = processes()?
        .into_iter()
        .filter(|(pid, args)| *pid != own && names_of(args).iter().any(|n| n == wanted))
        .map(|(pid, args)| (pid, args.join(" ")))
        .collect();
    match found.as_slice() {
        [(pid, _)] => Ok(*pid),
        [] => Err(Error::Message(format!("no process named '{wanted}' is running"))),
        many => Err(Error::Message(format!(
            "more than one process is named '{wanted}' ({}); attach by processId",
            many.iter().map(|(pid, line)| format!("{pid}: {line}")).collect::<Vec<_>>().join("; ")
        ))),
    }
}

/// Every process with its command line.
#[cfg(target_os = "linux")]
fn processes() -> Result<Vec<(u32, Vec<String>)>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir("/proc")?.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
        let Ok(raw) = std::fs::read(entry.path().join("cmdline")) else { continue };
        let args: Vec<String> = raw.split(|b| *b == 0).filter(|a| !a.is_empty()).map(|a| String::from_utf8_lossy(a).into_owned()).collect();
        if !args.is_empty() {
            out.push((pid, args));
        }
    }
    Ok(out)
}

#[cfg(target_os = "macos")]
fn processes() -> Result<Vec<(u32, Vec<String>)>> {
    let listing = std::process::Command::new("ps").args(["-axo", "pid=,args="]).output()?;
    Ok(String::from_utf8_lossy(&listing.stdout)
        .lines()
        .filter_map(|line| {
            let line = line.trim_start();
            let (pid, rest) = line.split_once(char::is_whitespace)?;
            Some((pid.parse().ok()?, rest.split_whitespace().map(str::to_string).collect()))
        })
        .collect())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn processes() -> Result<Vec<(u32, Vec<String>)>> {
    Err(Error::Unsupported("attaching by process name is built for Linux and macOS; on Windows give a processId".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Vec<String> {
        line.split(' ').map(str::to_string).collect()
    }

    #[test]
    fn a_process_answers_to_its_apphost_or_its_assembly() {
        assert_eq!(names_of(&args("/app/bin/Smoke attach")), vec!["Smoke"]);
        assert_eq!(names_of(&args("/usr/bin/dotnet /app/bin/Smoke.dll attach")), vec!["dotnet", "Smoke"]);
        assert_eq!(names_of(&args("dotnet exec --runtimeconfig x.json /app/Smoke.dll")), vec!["dotnet", "Smoke"]);
        assert_eq!(names_of(&args("C:\\app\\Smoke.exe")), vec!["Smoke"]);
        assert_eq!(names_of(&[]), Vec::<String>::new());
    }
}
