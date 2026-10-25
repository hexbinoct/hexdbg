//! The launch and attach settings this adapter reads, in one list: so a setting it does not
//! read is said to be ignored instead of silently dropped, and so the editor extension's
//! schema (`vscode-extension/package.json`) can be checked against what the adapter takes.
//!
//! An unknown setting is a console line, not a refusal: a configuration moved over from the
//! C# extension carries settings this adapter has no counterpart for (`requireExactSource`,
//! `launchBrowser`, `pipeTransport`), and refusing them would make the move more than
//! changing `"type"`. A typo is caught the same way -- `stopAtEntyr` is named, not obeyed.

use serde_json::Value;

/// Read by a `launch` only.
pub const LAUNCH: &[&str] = &["program", "args", "cwd", "env", "envFile", "console", "stopAtEntry", "noDebug"];

/// Read by an `attach` only.
pub const ATTACH: &[&str] = &["processId", "processName"];

/// Read by both.
pub const SHARED: &[&str] = &[
    "justMyCode",
    "enableStepFiltering",
    "funcEval",
    "funcEvalTimeoutMs",
    "sourceFileMap",
    "logging",
    "symbolOptions",
    "sourceLinkOptions",
    "suppressJITOptimizations",
    "autoAttachChildProcesses",
];

/// Read by the editor extension, not by this adapter (`vscode-extension/extension.js`):
/// `pipeTransport` says how to start the adapter on another machine, and has done its work by
/// the time the configuration arrives here.
pub const EDITOR: &[&str] = &["pipeTransport"];

/// The client's own keys, which it leaves in the configuration it sends: VS Code's
/// (`launch.json`'s common attributes, its resolved platform blocks) and DAP's. A key that
/// starts with `__` is a client's or this adapter's private one (`__sessionId`,
/// `__configurationTarget`, `__restart`, `children::PRIVATE_KEY`).
const CLIENT: &[&str] = &[
    "type",
    "request",
    "name",
    "preLaunchTask",
    "postDebugTask",
    "internalConsoleOptions",
    "presentation",
    "debugServer",
    "serverReadyAction",
    "suppressMultipleSessionWarning",
    "windows",
    "linux",
    "osx",
];

/// The settings in `args` (a `launch` when `launch`, else an `attach`) this adapter does
/// not read, by name (the order `serde_json` keeps an object's keys in).
pub fn ignored(args: &Value, launch: bool) -> Vec<String> {
    let own = if launch { LAUNCH } else { ATTACH };
    let Some(map) = args.as_object() else { return Vec::new() };
    map.keys()
        .filter(|k| !k.starts_with("__") && !own.contains(&k.as_str()) && !SHARED.contains(&k.as_str()) && !EDITOR.contains(&k.as_str()) && !CLIENT.contains(&k.as_str()))
        .cloned()
        .collect()
}

/// The console line naming them, or `None` when there are none.
pub fn ignored_line(args: &Value, launch: bool) -> Option<String> {
    let keys = ignored(args, launch);
    if keys.is_empty() {
        return None;
    }
    let what = if launch { "launch" } else { "attach" };
    let list = keys.iter().map(|k| format!("'{k}'")).collect::<Vec<_>>().join(", ");
    Some(if keys.len() == 1 {
        format!("hexdbg: {list} is not {} {what} setting this version reads, and is ignored. CONFIGURATION.md lists the settings.\n", if launch { "a" } else { "an" })
    } else {
        format!("hexdbg: {list} are not {what} settings this version reads, and are ignored. CONFIGURATION.md lists the settings.\n")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_typo_and_a_csharp_setting_are_named_the_clients_keys_are_not() {
        let args = json!({
            "type": "hexdbg", "request": "launch", "name": "x", "__sessionId": "s", "__configurationTarget": 6,
            "program": "/p.dll", "stopAtEntyr": true, "pipeTransport": { "pipeProgram": "ssh" }, "justMyCode": false, "requireExactSource": false, "preLaunchTask": "build",
        });
        assert_eq!(ignored(&args, true), ["requireExactSource", "stopAtEntyr"]);
        assert_eq!(
            ignored_line(&args, true).unwrap(),
            "hexdbg: 'requireExactSource', 'stopAtEntyr' are not launch settings this version reads, and are ignored. CONFIGURATION.md lists the settings.\n"
        );
        assert_eq!(ignored_line(&json!({ "program": "/p.dll", "noDebug": true }), true), None);
    }

    #[test]
    fn a_launch_setting_in_an_attach_is_named() {
        assert_eq!(ignored(&json!({ "processId": 1, "program": "/p.dll", "funcEval": "never" }), false), ["program"]);
        assert_eq!(ignored_line(&json!({ "processId": 1, "program": "/p.dll" }), false).unwrap(), "hexdbg: 'program' is not an attach setting this version reads, and is ignored. CONFIGURATION.md lists the settings.\n");
    }
}
