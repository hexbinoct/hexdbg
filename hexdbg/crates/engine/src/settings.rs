//! The func-eval setting: when hexdbg may run code in the debuggee to show a value
//! (`EVALUATOR.md` section 8 question 3, decided 2026-10-19).
//!
//! Visual Studio's Tools > Options shape, "Enable property evaluation and other implicit
//! function calls", as three modes:
//!
//! * `never` -- nothing the program declares ever runs because the debugger looked at it.
//!   Exactly the engine before the setting existed: a static whose type initializer has not
//!   run is refused, with the HRESULT that said so.
//! * `onRequest` (the default) -- an *implicit* evaluation (the Locals tree, a hover, a
//!   watch being re-read) still runs nothing; the value that needs program code is shown
//!   as a lazy node (DAP's `VariablePresentationHint.lazy`), and the user's explicit
//!   request runs it: expanding that node, or typing the expression in the Debug Console
//!   (an `evaluate` with context `repl`).
//! * `always` -- run it whenever a value needs it, the way netcoredbg, sharpdbg and
//!   Visual Studio do by default.
//!
//! Any mode but `never` runs with a timeout, after which the evaluation is aborted
//! (`ICorDebugEval::Abort`).
//!
//! **Where the setting comes from, highest first:** the launch (or attach) configuration's
//! `funcEval` / `funcEvalTimeoutMs` attributes, then the per-user settings file, then the
//! built-in default. Each of the two keys is resolved on its own, so a `launch.json` that
//! sets only the mode keeps the file's timeout.
//!
//! **The settings file** is JSON with the same two keys, and since 2026-11-01 the
//! preference settings and `logging` ([`Preferences`], [`FILE_KEYS`]), under the names a
//! launch configuration gives them:
//!
//! ```json
//! { "funcEval": "onRequest", "funcEvalTimeoutMs": 5000, "showCompilerGeneratedMembers": true }
//! ```
//!
//! found at, in order: `$HEXDBG_SETTINGS` (a path; for tests and for a machine that wants
//! one somewhere else), then `%APPDATA%\hexdbg\settings.json` on Windows, and on every
//! Unix, macOS included, `$XDG_CONFIG_HOME/hexdbg/settings.json` or
//! `~/.config/hexdbg/settings.json` -- one rule for the two Unix boxes, the one the
//! dotnet tooling's own `~/.config` users already expect. A missing file is no setting; a
//! file that is not JSON, or that carries a key this version does not know, is an error at
//! launch, because a typo that is silently ignored is a setting the user believes in and
//! does not have.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::{Error, Result};

/// When the debugger may run code in the debuggee to show a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FuncEvalMode {
    Never,
    OnRequest,
    Always,
}

impl FuncEvalMode {
    /// The spelling the setting uses, in a file, in `launch.json` and in a message.
    pub fn as_str(self) -> &'static str {
        match self {
            FuncEvalMode::Never => "never",
            FuncEvalMode::OnRequest => "onRequest",
            FuncEvalMode::Always => "always",
        }
    }

    fn parse(text: &str, from: &SettingSource) -> Result<Self> {
        match text {
            "never" => Ok(FuncEvalMode::Never),
            "onRequest" => Ok(FuncEvalMode::OnRequest),
            "always" => Ok(FuncEvalMode::Always),
            other => Err(Error::Message(format!(
                "unknown funcEval mode '{other}' in {from}; expected 'never', 'onRequest' or 'always'"
            ))),
        }
    }
}

/// Where one resolved value came from, so the agent surface (and a message) can say why
/// the debugger is behaving as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingSource {
    /// The launch or attach configuration.
    Launch,
    /// The per-user settings file, at this path.
    File(PathBuf),
    /// Nothing set it.
    Default,
}

impl std::fmt::Display for SettingSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SettingSource::Launch => f.write_str("the launch configuration"),
            SettingSource::File(path) => write!(f, "the settings file {}", path.display()),
            SettingSource::Default => f.write_str("the built-in default"),
        }
    }
}

/// What a launch or attach configuration says, unvalidated: the two attributes as the
/// client sent them. `None` is "not set here", and the file or the default decides.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FuncEvalOverrides {
    pub mode: Option<String>,
    pub timeout_ms: Option<u64>,
}

/// The setting in force for a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuncEvalSettings {
    pub mode: FuncEvalMode,
    /// How long one evaluation may run before it is aborted.
    pub timeout: Duration,
    pub mode_from: SettingSource,
    pub timeout_from: SettingSource,
}

/// netcoredbg's 5 seconds, which it takes from Visual Studio's `NormalEvalTimeout`.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_millis(5000);
/// Ten minutes: past that a timeout is a typo, not a choice.
const MAX_TIMEOUT_MS: u64 = 600_000;

impl Default for FuncEvalSettings {
    fn default() -> Self {
        Self { mode: FuncEvalMode::OnRequest, timeout: DEFAULT_TIMEOUT, mode_from: SettingSource::Default, timeout_from: SettingSource::Default }
    }
}

impl FuncEvalSettings {
    /// Resolve the setting for a session: the configuration's values over the file's over
    /// the default, each key on its own. `file` is the settings file to consult (normally
    /// [`settings_path`]); a missing file is no setting.
    pub fn resolve(overrides: &FuncEvalOverrides, file: Option<&Path>) -> Result<Self> {
        let mut out = FuncEvalSettings::default();
        if let Some(path) = file {
            if let Some(from_file) = read_file(path)? {
                let source = SettingSource::File(path.to_path_buf());
                if let Some(mode) = from_file.mode {
                    out.mode = FuncEvalMode::parse(&mode, &source)?;
                    out.mode_from = source.clone();
                }
                if let Some(ms) = from_file.timeout_ms {
                    out.timeout = timeout(ms, &source)?;
                    out.timeout_from = source;
                }
            }
        }
        if let Some(mode) = &overrides.mode {
            out.mode = FuncEvalMode::parse(mode, &SettingSource::Launch)?;
            out.mode_from = SettingSource::Launch;
        }
        if let Some(ms) = overrides.timeout_ms {
            out.timeout = timeout(ms, &SettingSource::Launch)?;
            out.timeout_from = SettingSource::Launch;
        }
        Ok(out)
    }

    /// [`resolve`](Self::resolve) against the per-user file where this machine keeps it.
    pub fn for_session(overrides: &FuncEvalOverrides) -> Result<Self> {
        Self::resolve(overrides, settings_path().as_deref())
    }
}

fn timeout(ms: u64, from: &SettingSource) -> Result<Duration> {
    if ms == 0 || ms > MAX_TIMEOUT_MS {
        return Err(Error::Message(format!(
            "funcEvalTimeoutMs {ms} in {from} is out of range; it is milliseconds, from 1 to {MAX_TIMEOUT_MS}"
        )));
    }
    Ok(Duration::from_millis(ms))
}

/// The per-user settings file: `$HEXDBG_SETTINGS` when set, else the platform's
/// configuration directory (module docs). `None` when there is no home to look in.
pub fn settings_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("HEXDBG_SETTINGS").filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(path));
    }
    let dir = if cfg!(windows) {
        std::env::var_os("APPDATA").filter(|p| !p.is_empty()).map(PathBuf::from)?
    } else {
        match std::env::var_os("XDG_CONFIG_HOME").filter(|p| !p.is_empty()).map(PathBuf::from) {
            // The XDG specification ignores a relative value, and so does this.
            Some(xdg) if xdg.is_absolute() => xdg,
            _ => PathBuf::from(std::env::var_os("HOME").filter(|p| !p.is_empty())?).join(".config"),
        }
    };
    Some(dir.join("hexdbg").join("settings.json"))
}

/// The file's two func-eval keys, unvalidated. `Ok(None)` when there is no file.
struct FromFile {
    mode: Option<String>,
    timeout_ms: Option<u64>,
}

/// Every key the settings file may carry: the func-eval pair, `logging`, and the
/// preferences ([`Preferences`]). Anything else is refused, as a typo is.
pub const FILE_KEYS: &[&str] = &[
    "funcEval",
    "funcEvalTimeoutMs",
    "funcEvalCallBudget",
    "funcEvalMakeExceptions",
    "funcEvalBoxStructCopies",
    "showCompilerGeneratedMembers",
    "throwTypeFormat",
    "enableSetElementWrites",
    "enableDebugConsoleAssignment",
    "enableWriteMemory",
    "showRegisters",
    "logging",
];

/// The keys of `logging` the file may carry.
pub const FILE_LOGGING_KEYS: &[&str] = &["exceptions", "moduleLoad", "failedBreakpointConditions"];

/// The settings file as a JSON object, its keys checked against [`FILE_KEYS`] (and
/// `logging`'s against [`FILE_LOGGING_KEYS`]). `Ok(None)` when there is no file.
pub fn read_settings_file(path: &Path) -> Result<Option<serde_json::Map<String, serde_json::Value>>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Error::Message(format!("the settings file {} could not be read: {e}", path.display()))),
    };
    let bad = |why: String| Error::Message(format!("the settings file {} {why}", path.display()));
    let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| bad(format!("is not valid JSON: {e}")))?;
    let serde_json::Value::Object(object) = json else { return Err(bad("is not a JSON object".into())) };
    let known = |list: &[&str]| list.iter().map(|k| format!("'{k}'")).collect::<Vec<_>>().join(", ");
    for (key, value) in &object {
        if !FILE_KEYS.contains(&key.as_str()) {
            return Err(bad(format!("has the key '{key}', which this version of hexdbg does not know (it reads {})", known(FILE_KEYS))));
        }
        if key == "logging" {
            let logging = value.as_object().ok_or_else(|| bad(format!("has logging {value}, which is not an object")))?;
            if let Some(sub) = logging.keys().find(|k| !FILE_LOGGING_KEYS.contains(&k.as_str())) {
                return Err(bad(format!("has the key 'logging.{sub}', which this version of hexdbg does not know (it reads {} under 'logging')", known(FILE_LOGGING_KEYS))));
            }
        }
    }
    Ok(Some(object))
}

fn read_file(path: &Path) -> Result<Option<FromFile>> {
    let Some(object) = read_settings_file(path)? else { return Ok(None) };
    let bad = |why: String| Error::Message(format!("the settings file {} {why}", path.display()));
    let mut out = FromFile { mode: None, timeout_ms: None };
    if let Some(value) = object.get("funcEval") {
        out.mode = Some(value.as_str().ok_or_else(|| bad(format!("has funcEval {value}, which is not a string")))?.to_string());
    }
    if let Some(value) = object.get("funcEvalTimeoutMs") {
        out.timeout_ms = Some(value.as_u64().ok_or_else(|| bad(format!("has funcEvalTimeoutMs {value}, which is not a whole number of milliseconds")))?);
    }
    Ok(Some(out))
}

/// How a throw's DAP `type` is written (`throwTypeFormat`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThrowTypeFormat {
    /// Visual Studio's `declared {thrown}`, `int {System.DivideByZeroException}`, where the
    /// declared type is known (the user's decision (b) of 2026-10-31): the default.
    DeclaredAndThrown,
    /// The exception's type alone, `System.DivideByZeroException` (hexdbg before (b)).
    Thrown,
}

/// The preference settings (2026-11-01): questions of taste or policy the user answered
/// one way, each a setting so that a developer who wants the other answer can have it,
/// defaulting to the answer on record, so that a configuration that sets nothing behaves
/// exactly as before. Correctness questions are not here: whether a placeholder is
/// answered, or what a value is, has one answer.
///
/// Read as `funcEval` is: the launch (or attach) configuration's value, else the settings
/// file's, else the default, key by key ([`Preferences::resolve`]). The engine reads the
/// first six (`Request::Preferences`); the protocol layer reads the rest (a console line,
/// a capability, how an `evaluate` is routed), resolved here so that the file is read in
/// one place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preferences {
    /// `showCompilerGeneratedMembers` (decision (e) of 2026-10-31: hidden). True lists the
    /// fields the compiler named for itself (`<>1__state`, a hoisted `<i>5__1`,
    /// `CS$<>8__locals1`) in an expansion under their own names, as before (e).
    pub show_compiler_generated_members: bool,
    /// `throwTypeFormat` (decision (b): Visual Studio's).
    pub throw_type_format: ThrowTypeFormat,
    /// `funcEvalMakeExceptions` (decision (g): on). Off, no exception object is ever made
    /// in the program for a throw the interpreter ran alone: the throw has no object, as
    /// under `never`.
    pub make_exceptions: bool,
    /// `funcEvalCallBudget` (question 7: 64): the calls one request makes in the program
    /// before what still needs one is offered by name.
    pub call_budget: usize,
    /// `funcEvalBoxStructCopies` (question 3: allowed): a copy of a struct boxed in the
    /// program to be passed to a call (step 5). Off, refused by name.
    pub box_struct_copies: bool,
    /// `enableSetElementWrites` (question 15: writable): an element of a `SortedSet<T>` or
    /// `HashSet<T>` written through its view. Off, refused as an immutable set's is.
    pub set_element_writes: bool,
    /// `enableDebugConsoleAssignment` (question 9: off). The protocol layer's.
    pub debug_console_assignment: bool,
    /// `enableWriteMemory` (question 2: offered). The protocol layer's.
    pub write_memory: bool,
    /// `showRegisters` (2026-12-20: off, so the scopes every client and difftest see do not
    /// move unless asked). True adds a `Registers` scope to each frame (`registers.rs`).
    pub show_registers: bool,
    /// `logging.exceptions` (vsdbg's, on). The protocol layer's.
    pub log_exceptions: bool,
    /// `logging.moduleLoad` (question 5: off). The protocol layer's.
    pub log_module_load: bool,
    /// `logging.failedBreakpointConditions` (decision (a): off). The protocol layer's.
    pub log_failed_conditions: bool,
}

/// `funcEvalCallBudget`'s default (`session.rs`: 16 until step 3, 64 since).
pub const DEFAULT_CALL_BUDGET: usize = 64;
/// Past a thousand calls one request is a typo, not a budget: each call re-runs the whole
/// evaluation.
pub const MAX_CALL_BUDGET: u64 = 1000;

impl Default for Preferences {
    fn default() -> Self {
        Preferences {
            show_compiler_generated_members: false,
            throw_type_format: ThrowTypeFormat::DeclaredAndThrown,
            make_exceptions: true,
            call_budget: DEFAULT_CALL_BUDGET,
            box_struct_copies: true,
            set_element_writes: true,
            debug_console_assignment: false,
            write_memory: true,
            show_registers: false,
            log_exceptions: true,
            log_module_load: false,
            log_failed_conditions: false,
        }
    }
}

impl Preferences {
    /// The preferences for a session: each key from `launch` (a launch or attach request's
    /// `arguments`), else from the settings file at `file`, else its default. A value of the
    /// wrong shape, in either, is an error naming the key and where it was; `null` in the
    /// configuration is "not set here".
    pub fn resolve(launch: &serde_json::Value, file: Option<&Path>) -> Result<Preferences> {
        let from_file = match file {
            Some(path) => read_settings_file(path)?.map(|o| (serde_json::Value::Object(o), path.to_path_buf())),
            None => None,
        };
        let get = |v: &serde_json::Value, key: &str| -> Option<serde_json::Value> {
            let v = match key.split_once('.') {
                Some((outer, inner)) => &v[outer][inner],
                None => &v[key],
            };
            (!v.is_null()).then(|| v.clone())
        };
        let pick = |key: &str| -> Option<(serde_json::Value, SettingSource)> {
            get(launch, key).map(|v| (v, SettingSource::Launch)).or_else(|| {
                let (object, path) = from_file.as_ref()?;
                get(object, key).map(|v| (v, SettingSource::File(path.clone())))
            })
        };
        let flag = |key: &str, default: bool| -> Result<bool> {
            match pick(key) {
                None => Ok(default),
                Some((v, from)) => v.as_bool().ok_or_else(|| Error::Message(format!("{key} {v} in {from} is not true or false"))),
            }
        };
        let d = Preferences::default();
        let mut out = Preferences {
            show_compiler_generated_members: flag("showCompilerGeneratedMembers", d.show_compiler_generated_members)?,
            make_exceptions: flag("funcEvalMakeExceptions", d.make_exceptions)?,
            box_struct_copies: flag("funcEvalBoxStructCopies", d.box_struct_copies)?,
            set_element_writes: flag("enableSetElementWrites", d.set_element_writes)?,
            debug_console_assignment: flag("enableDebugConsoleAssignment", d.debug_console_assignment)?,
            write_memory: flag("enableWriteMemory", d.write_memory)?,
            show_registers: flag("showRegisters", d.show_registers)?,
            log_exceptions: flag("logging.exceptions", d.log_exceptions)?,
            log_module_load: flag("logging.moduleLoad", d.log_module_load)?,
            log_failed_conditions: flag("logging.failedBreakpointConditions", d.log_failed_conditions)?,
            ..d
        };
        if let Some((v, from)) = pick("throwTypeFormat") {
            out.throw_type_format = match v.as_str() {
                Some("declaredAndThrown") => ThrowTypeFormat::DeclaredAndThrown,
                Some("thrown") => ThrowTypeFormat::Thrown,
                _ => return Err(Error::Message(format!("throwTypeFormat {v} in {from} is not one of 'declaredAndThrown', 'thrown'"))),
            };
        }
        if let Some((v, from)) = pick("funcEvalCallBudget") {
            match v.as_u64() {
                Some(n) if (1..=MAX_CALL_BUDGET).contains(&n) => out.call_budget = n as usize,
                _ => return Err(Error::Message(format!("funcEvalCallBudget {v} in {from} is not a whole number of calls from 1 to {MAX_CALL_BUDGET}"))),
            }
        }
        Ok(out)
    }

    /// [`resolve`](Self::resolve) against the per-user file where this machine keeps it.
    pub fn for_session(launch: &serde_json::Value) -> Result<Preferences> {
        Self::resolve(launch, settings_path().as_deref())
    }
}

thread_local! {
    /// The preferences of the session this controller thread runs (`Request::Preferences`),
    /// read where each one decides, as `funceval`'s mode is.
    static PREFERENCES: std::cell::RefCell<Preferences> = std::cell::RefCell::new(Preferences::default());
}

pub(crate) fn set_preferences(preferences: Preferences) {
    PREFERENCES.with(|p| *p.borrow_mut() = preferences);
}

/// Read the session's preferences.
pub(crate) fn preferences<T>(f: impl FnOnce(&Preferences) -> T) -> T {
    PREFERENCES.with(|p| f(&p.borrow()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, text: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hexdbg-settings-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        path
    }

    fn launch(mode: Option<&str>, timeout_ms: Option<u64>) -> FuncEvalOverrides {
        FuncEvalOverrides { mode: mode.map(str::to_string), timeout_ms }
    }

    #[test]
    fn the_default_is_on_request_with_five_seconds() {
        let s = FuncEvalSettings::resolve(&launch(None, None), None).unwrap();
        assert_eq!(s, FuncEvalSettings::default());
        assert_eq!(s.mode, FuncEvalMode::OnRequest);
        assert_eq!(s.timeout, Duration::from_millis(5000));
        assert_eq!(s.mode_from, SettingSource::Default);
        // A file that does not exist is no setting, not an error.
        let missing = std::env::temp_dir().join("hexdbg-settings-test-no-such-dir").join("settings.json");
        assert_eq!(FuncEvalSettings::resolve(&launch(None, None), Some(&missing)).unwrap(), FuncEvalSettings::default());
    }

    #[test]
    fn launch_overrides_file_overrides_default_key_by_key() {
        let path = file("both.json", r#"{ "funcEval": "never", "funcEvalTimeoutMs": 250 }"#);
        let from_file = FuncEvalSettings::resolve(&launch(None, None), Some(&path)).unwrap();
        assert_eq!((from_file.mode, from_file.timeout), (FuncEvalMode::Never, Duration::from_millis(250)));
        assert_eq!(from_file.mode_from, SettingSource::File(path.clone()));

        let mode_only = FuncEvalSettings::resolve(&launch(Some("always"), None), Some(&path)).unwrap();
        assert_eq!(mode_only.mode, FuncEvalMode::Always);
        assert_eq!(mode_only.mode_from, SettingSource::Launch);
        assert_eq!(mode_only.timeout, Duration::from_millis(250), "the file's timeout stands when the launch sets only the mode");
        assert_eq!(mode_only.timeout_from, SettingSource::File(path.clone()));

        let both = FuncEvalSettings::resolve(&launch(Some("onRequest"), Some(9000)), Some(&path)).unwrap();
        assert_eq!((both.mode, both.timeout), (FuncEvalMode::OnRequest, Duration::from_millis(9000)));
        assert_eq!((both.mode_from, both.timeout_from), (SettingSource::Launch, SettingSource::Launch));

        let partial = file("mode.json", r#"{ "funcEval": "always" }"#);
        let s = FuncEvalSettings::resolve(&launch(None, None), Some(&partial)).unwrap();
        assert_eq!((s.mode, s.timeout, s.timeout_from), (FuncEvalMode::Always, DEFAULT_TIMEOUT, SettingSource::Default));
    }

    #[test]
    fn an_unknown_mode_is_refused_and_says_where_it_came_from() {
        let err = FuncEvalSettings::resolve(&launch(Some("sometimes"), None), None).unwrap_err().to_string();
        assert!(err.contains("unknown funcEval mode 'sometimes' in the launch configuration"), "{err}");
        assert!(err.contains("'never', 'onRequest' or 'always'"), "{err}");
        // The spelling is exact: the setting is one word per mode, as launch.json writes it.
        assert!(FuncEvalSettings::resolve(&launch(Some("OnRequest"), None), None).is_err());
        let path = file("bad-mode.json", r#"{ "funcEval": "on-request" }"#);
        let err = FuncEvalSettings::resolve(&launch(None, None), Some(&path)).unwrap_err().to_string();
        assert!(err.contains("unknown funcEval mode 'on-request' in the settings file"), "{err}");
        // A valid launch value does not excuse a bad file: the file is read either way.
        assert!(FuncEvalSettings::resolve(&launch(Some("never"), None), Some(&path)).is_err());
    }

    #[test]
    fn a_malformed_file_or_value_is_refused() {
        let not_json = file("not-json.json", "funcEval = always");
        assert!(FuncEvalSettings::resolve(&launch(None, None), Some(&not_json)).unwrap_err().to_string().contains("is not valid JSON"));
        let typo = file("typo.json", r#"{ "funcEvl": "always" }"#);
        let err = FuncEvalSettings::resolve(&launch(None, None), Some(&typo)).unwrap_err().to_string();
        assert!(err.contains("the key 'funcEvl'"), "{err}");
        let number = file("number.json", r#"{ "funcEval": 2 }"#);
        assert!(FuncEvalSettings::resolve(&launch(None, None), Some(&number)).unwrap_err().to_string().contains("not a string"));
        let ms = file("ms.json", r#"{ "funcEvalTimeoutMs": "5s" }"#);
        assert!(FuncEvalSettings::resolve(&launch(None, None), Some(&ms)).unwrap_err().to_string().contains("not a whole number"));
        assert!(FuncEvalSettings::resolve(&launch(None, Some(0)), None).unwrap_err().to_string().contains("out of range"));
        assert!(FuncEvalSettings::resolve(&launch(None, Some(600_001)), None).is_err());
        assert!(FuncEvalSettings::resolve(&launch(None, Some(600_000)), None).is_ok());
    }

    /// A configuration that sets nothing, and a file that sets nothing, is the recorded
    /// answers, every one.
    #[test]
    fn the_preferences_default_to_the_recorded_answers() {
        let p = Preferences::resolve(&serde_json::json!({ "program": "/p.dll" }), None).unwrap();
        assert_eq!(p, Preferences::default());
        assert!(!p.show_compiler_generated_members, "(e) hide");
        assert_eq!(p.throw_type_format, ThrowTypeFormat::DeclaredAndThrown, "(b) Visual Studio's");
        assert!(p.make_exceptions, "(g) build the object");
        assert!(!p.log_failed_conditions, "(a) no console line");
        assert!(p.write_memory, "question 2: offered");
        assert_eq!(p.call_budget, 64, "question 7");
        assert!(p.box_struct_copies, "question 3: allowed");
        assert!(p.set_element_writes, "question 15: writable");
        assert!(!p.debug_console_assignment, "question 9: not routed");
        assert!(!p.show_registers, "2026-12-20: no Registers scope unless asked");
        assert!(p.log_exceptions && !p.log_module_load, "logging as before");
        let empty = file("empty.json", "{}");
        assert_eq!(Preferences::resolve(&serde_json::Value::Null, Some(&empty)).unwrap(), Preferences::default());
    }

    /// Every preference read from the configuration, its non-default side; the file's value
    /// where the configuration has none, key by key, `logging`'s keys one by one.
    #[test]
    fn the_preferences_are_read_from_the_configuration_over_the_file() {
        let launch = serde_json::json!({
            "showCompilerGeneratedMembers": true, "throwTypeFormat": "thrown", "funcEvalMakeExceptions": false,
            "funcEvalCallBudget": 200, "funcEvalBoxStructCopies": false, "enableSetElementWrites": false,
            "enableDebugConsoleAssignment": true, "enableWriteMemory": false, "showRegisters": true,
            "logging": { "exceptions": false, "moduleLoad": true, "failedBreakpointConditions": true },
        });
        let p = Preferences::resolve(&launch, None).unwrap();
        assert_eq!(
            p,
            Preferences {
                show_compiler_generated_members: true,
                throw_type_format: ThrowTypeFormat::Thrown,
                make_exceptions: false,
                call_budget: 200,
                box_struct_copies: false,
                set_element_writes: false,
                debug_console_assignment: true,
                write_memory: false,
                show_registers: true,
                log_exceptions: false,
                log_module_load: true,
                log_failed_conditions: true,
            }
        );
        let path = file("prefs.json", r#"{ "funcEvalCallBudget": 10, "throwTypeFormat": "thrown", "logging": { "failedBreakpointConditions": true }, "funcEval": "never" }"#);
        let from_file = Preferences::resolve(&serde_json::json!({ "throwTypeFormat": "declaredAndThrown", "logging": { "moduleLoad": true } }), Some(&path)).unwrap();
        assert_eq!(from_file.call_budget, 10, "the file's, the configuration having none");
        assert_eq!(from_file.throw_type_format, ThrowTypeFormat::DeclaredAndThrown, "the configuration's over the file's");
        assert!(from_file.log_failed_conditions && from_file.log_module_load && from_file.log_exceptions, "logging key by key");
        // The func-eval pair in the same file is still the func-eval setting's.
        assert_eq!(FuncEvalSettings::resolve(&self::launch(None, None), Some(&path)).unwrap().mode, FuncEvalMode::Never);
    }

    #[test]
    fn a_preference_of_the_wrong_shape_is_refused_and_says_where() {
        let refused = |v: serde_json::Value| Preferences::resolve(&v, None).unwrap_err().to_string();
        assert_eq!(refused(serde_json::json!({ "showCompilerGeneratedMembers": "yes" })), "showCompilerGeneratedMembers \"yes\" in the launch configuration is not true or false");
        assert!(refused(serde_json::json!({ "throwTypeFormat": "vs" })).contains("not one of 'declaredAndThrown', 'thrown'"));
        assert!(refused(serde_json::json!({ "funcEvalCallBudget": 0 })).contains("from 1 to 1000"));
        assert!(refused(serde_json::json!({ "funcEvalCallBudget": 1001 })).contains("from 1 to 1000"));
        assert!(refused(serde_json::json!({ "funcEvalCallBudget": 2.5 })).contains("from 1 to 1000"));
        assert!(refused(serde_json::json!({ "logging": { "failedBreakpointConditions": 1 } })).starts_with("logging.failedBreakpointConditions 1 in the launch configuration"));
        assert_eq!(Preferences::resolve(&serde_json::json!({ "funcEvalCallBudget": 1000 }), None).unwrap().call_budget, 1000);
        let typo = file("pref-typo.json", r#"{ "showCompilerGeneratedMember": true }"#);
        assert!(Preferences::resolve(&serde_json::Value::Null, Some(&typo)).unwrap_err().to_string().contains("the key 'showCompilerGeneratedMember'"));
        let sub = file("pref-logging.json", r#"{ "logging": { "engineLogging": true } }"#);
        assert!(Preferences::resolve(&serde_json::Value::Null, Some(&sub)).unwrap_err().to_string().contains("the key 'logging.engineLogging'"));
        let bad = file("pref-bad.json", r#"{ "enableWriteMemory": "no" }"#);
        let err = Preferences::resolve(&serde_json::Value::Null, Some(&bad)).unwrap_err().to_string();
        assert!(err.starts_with("enableWriteMemory \"no\" in the settings file "), "{err}");
    }

    #[test]
    fn the_file_is_found_by_env_var_then_platform_directory() {
        // One test owns the variables it sets: nothing else in this binary reads them.
        let saved = std::env::var_os("HEXDBG_SETTINGS");
        std::env::set_var("HEXDBG_SETTINGS", "/somewhere/else.json");
        assert_eq!(settings_path(), Some(PathBuf::from("/somewhere/else.json")));
        std::env::remove_var("HEXDBG_SETTINGS");
        let found = settings_path();
        match saved {
            Some(v) => std::env::set_var("HEXDBG_SETTINGS", v),
            None => std::env::remove_var("HEXDBG_SETTINGS"),
        }
        if let Some(path) = found {
            assert!(path.ends_with(Path::new("hexdbg").join("settings.json")), "{}", path.display());
            if !cfg!(windows) && std::env::var_os("XDG_CONFIG_HOME").is_none() {
                assert!(path.to_string_lossy().contains(".config"), "{}", path.display());
            }
        }
    }
}
