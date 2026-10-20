"""Adapter definitions — one per debugger under test.

ROADMAP 6.1 wants three of these: our engine, netcoredbg and sharpdbg. Both oracles exist
today -- netcoredbg (tools/netcoredbg/, version 3.2.0-1092, the version ROADMAP 3
baselines against) and sharpdbg (refs/sharpdbg/, built by tools/get_sharpdbg.py). Both
speak DAP via `--interpreter=vscode`, so each is one class here and nothing else in the
harness needs to know. Our engine slots in the same way.

Legal note carried from ROADMAP 6: netcoredbg and sharpdbg are MIT, so diffing against
them is fine with attribution preserved. **vsdbg is not** — read its EULA before wiring it
in as an automated oracle; do not decompile it under any reading.
"""

from __future__ import annotations

import os
import shutil
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent.parent


class Adapter:
    name = "abstract"

    def argv(self) -> list[str]:
        raise NotImplementedError

    def initialize_args(self) -> dict:
        return {
            "clientID": "difftest",
            "clientName": "hexdbg differential harness",
            "adapterID": "coreclr",
            "pathFormat": "path",
            "linesStartAt1": True,
            "columnsStartAt1": True,
            "supportsVariableType": True,
            "supportsVariablePaging": False,
            "supportsRunInTerminalRequest": False,
            "supportsMemoryReferences": False,
            "supportsProgressReporting": False,
            "locale": "en-us",
        }

    def launch_args(self, program: str, cwd: str, scenario: dict) -> dict:
        return {
            "name": scenario.get("name", "difftest"),
            "type": "coreclr",
            "request": "launch",
            "program": program,
            "args": scenario.get("args", []),
            "cwd": cwd,
            # Both are scenario knobs rather than constants. `justMyCode` changes where a
            # step lands -- whether an accessor or a framework frame is stepped into --
            # so a stepping scenario has to be able to say which policy it is asking
            # about; netcoredbg's own suite tests both. `stopAtEntry` is what its stepping
            # tests start from, and is the honest starting point for a ported step chain.
            "stopAtEntry": scenario.get("stop_at_entry", False),
            "justMyCode": scenario.get("just_my_code", True),
            "console": "internalConsole",
            "env": {},
            # `enableStepFiltering` (vsdbg's name, netcoredbg's too): step through
            # property accessors and operators rather than into them. Sent only when the
            # scenario says, so every capture taken before the knob existed is unchanged;
            # every adapter's default is on.
            **({"enableStepFiltering": scenario["enable_step_filtering"]}
               if "enable_step_filtering" in scenario else {}),
        }

    def attach_args(self, pid: int, scenario: dict) -> dict:
        """The `attach` request for a process the harness started itself: the pid, and
        the same policy knobs a launch carries, since they shape what is captured."""
        return {
            "name": scenario.get("name", "difftest"),
            "type": "coreclr",
            "request": "attach",
            "processId": pid,
            "justMyCode": scenario.get("just_my_code", True),
            **({"enableStepFiltering": scenario["enable_step_filtering"]}
               if "enable_step_filtering" in scenario else {}),
        }

    def available(self) -> str | None:
        """Return None if usable, else a human-readable reason it is not."""
        return None

    def version(self) -> str | None:
        """Identify the exact build, so a judgement can be attributed to one."""
        return None


class NetCoreDbg(Adapter):
    name = "netcoredbg"

    def __init__(self, path: str | None = None):
        self.path = path or self._discover()

    @staticmethod
    def _discover() -> str | None:
        candidates = [
            REPO_ROOT / "tools" / "netcoredbg" / "netcoredbg" / "netcoredbg.exe",
            REPO_ROOT / "tools" / "netcoredbg" / "netcoredbg" / "netcoredbg",
            REPO_ROOT / "tools" / "netcoredbg" / "netcoredbg.exe",
        ]
        for candidate in candidates:
            if candidate.is_file():
                return str(candidate)
        found = shutil.which("netcoredbg")
        return found

    def argv(self) -> list[str]:
        return [self.path, "--interpreter=vscode"]

    def available(self) -> str | None:
        if not self.path or not os.path.isfile(self.path):
            return ("netcoredbg not found; run `python tools/get_netcoredbg.py` "
                    "from the repo root")
        return None


class SharpDbg(Adapter):
    """MattParkerDev/sharpdbg — the second oracle ROADMAP 6.1 asks for.

    C# on ClrDebug, and a genuinely different implementation rather than another runtime
    of the same one, so this is the first arm that can make the suite disagree for a
    reason that is about a *debugger* being wrong. It speaks the same DAP dialect
    (`--interpreter=vscode`), so nothing outside this class changes.

    MIT. `tools/get_sharpdbg.py` clones and builds it and records the exact commit in
    `refs/sharpdbg-version.txt`; `version()` reports that next to a divergence so a
    judgement is attributable to a build.
    """

    name = "sharpdbg"

    def __init__(self, path: str | None = None):
        self.path = path or self._discover()

    @staticmethod
    def _discover() -> str | None:
        built = REPO_ROOT / "refs" / "sharpdbg" / "artifacts" / "bin" / "SharpDbg.Cli"
        # The artifacts layout casing differs between the README ("Debug") and what the
        # SDK writes here ("debug"), and it is case-sensitive off Windows; glob both.
        for pattern in ("*/SharpDbg.Cli.exe", "*/SharpDbg.Cli"):
            for candidate in sorted(built.glob(pattern)):
                if candidate.is_file():
                    return str(candidate)
        return shutil.which("sharpdbg")

    def argv(self) -> list[str]:
        return [self.path, "--interpreter=vscode"]

    def version(self) -> str | None:
        stamp = REPO_ROOT / "refs" / "sharpdbg-version.txt"
        if stamp.is_file():
            return stamp.read_text(encoding="utf-8").strip()
        return None

    def available(self) -> str | None:
        if not self.path or not os.path.isfile(self.path):
            return ("sharpdbg not found; run `python tools/get_sharpdbg.py` "
                    "from the repo root (clones and builds it; needs the .NET 10 SDK)")
        return None


class HexDbg(Adapter):
    """Our engine (`hexdbg/`, Rust) -- the third arm ROADMAP 6.1 always wanted.

    Two oracles make a divergence informative; this arm is what makes one adjudicable,
    because every judgement recorded about netcoredbg and sharpdbg already says which
    behaviour is a gap and which is the reference. Built with `cargo build --release`
    in `hexdbg/`; the debug build is picked up too, release preferred.

    **Release is preferred, which is a trap worth knowing about.** `cargo build` alone
    writes `target/debug/` and leaves an older `target/release/hexdbg.exe` in place, and
    this arm would then run the stale one -- a whole suite that passes while measuring code
    that is no longer there. It happened on 2026-09-12 and cost a 15-minute run that came
    back green because nothing under test had changed. `_stale_warning` now says so.
    """

    name = "hexdbg"

    def __init__(self, path: str | None = None):
        self.path = path or self._discover()
        warning = self._stale_warning()
        if warning:
            print(warning, file=sys.stderr)

    @staticmethod
    def _discover() -> str | None:
        target = REPO_ROOT / "hexdbg" / "target"
        for profile in ("release", "debug"):
            for candidate in (target / profile / "hexdbg.exe", target / profile / "hexdbg"):
                if candidate.is_file():
                    return str(candidate)
        return shutil.which("hexdbg")

    def _stale_warning(self) -> str | None:
        """Say so when the binary about to be diffed is older than the source it came from.

        A stale binary is the one failure mode of this harness that produces a *green* run
        rather than a red one, so it has to be loud. Compared against every `.rs` under
        `hexdbg/crates`, which is where a change that would move a judgement lives --
        except the integration tests under `crates/*/tests/`, which are never linked into
        the binary. Editing one of those used to make every later scenario cry wolf while
        the binary was genuinely current (recorded 2026-09-18, hit again the same day), and
        a warning that fires when nothing is wrong is how the real one gets ignored. A
        `#[cfg(test)] mod tests` inside a `src/` file still trips it; that one cannot be
        told apart from the code beside it by path.
        """
        if not self.path or not os.path.isfile(self.path):
            return None
        crates = REPO_ROOT / "hexdbg" / "crates"
        if not crates.is_dir():
            return None
        newest = 0.0
        newest_file = None
        for source in crates.rglob("*.rs"):
            if "tests" in source.relative_to(crates).parts[1:2]:
                continue
            stamp = source.stat().st_mtime
            if stamp > newest:
                newest, newest_file = stamp, source
        built = os.path.getmtime(self.path)
        if newest <= built:
            return None
        return (
            "\nWARNING: %s is OLDER than %s.\n"
            "         This run would diff a stale binary and could come back green while\n"
            "         measuring code that is no longer there. Rebuild before trusting it:\n"
            "             cd hexdbg && cargo build --release\n"
            "         (release is preferred over debug, so `cargo build` alone is not enough.)\n"
            % (os.path.relpath(self.path, REPO_ROOT), os.path.relpath(newest_file, REPO_ROOT))
        )

    #: The func-eval mode the arm runs in when neither the arm nor the scenario names one:
    #: the engine's own default (EVALUATOR.md section 8 question 3, 2026-10-19).
    DEFAULT_FUNC_EVAL = "onRequest"

    @classmethod
    def func_eval(cls, scenario: dict) -> str:
        """The func-eval mode this arm runs `scenario` in: the arm's own `func_eval` (run.py
        hands the arm entry over as `_arm`), else the scenario's, else the engine default.

        Always sent, never left to the engine: hexdbg also reads a per-user settings file
        (`~/.config/hexdbg/settings.json`, `%APPDATA%\\hexdbg\\settings.json`), and an archive
        whose mode came from whatever file the box happened to have would not say what it
        measured. The oracles always func-eval; this is the one arm whose mode is a knob.
        """
        arm = scenario.get("_arm") or {}
        return arm.get("func_eval") or scenario.get("func_eval") or cls.DEFAULT_FUNC_EVAL

    @staticmethod
    def _func_eval_timeout(scenario: dict) -> dict:
        arm = scenario.get("_arm") or {}
        timeout = arm.get("func_eval_timeout_ms") or scenario.get("func_eval_timeout_ms")
        return {"funcEvalTimeoutMs": timeout} if timeout else {}

    def launch_args(self, program: str, cwd: str, scenario: dict) -> dict:
        return {**super().launch_args(program, cwd, scenario),
                "funcEval": self.func_eval(scenario), **self._func_eval_timeout(scenario)}

    def attach_args(self, pid: int, scenario: dict) -> dict:
        return {**super().attach_args(pid, scenario),
                "funcEval": self.func_eval(scenario), **self._func_eval_timeout(scenario)}

    def argv(self) -> list[str]:
        return [self.path, "--interpreter=vscode"]

    def version(self) -> str | None:
        # The commit the binary was built from, so a judgement is attributable to a build
        # the way the sharpdbg pin is.
        try:
            import subprocess
            head = subprocess.run(["git", "rev-parse", "--short", "HEAD"], cwd=REPO_ROOT,
                                  capture_output=True, text=True, timeout=10)
            return head.stdout.strip() or None
        except Exception:
            return None

    def available(self) -> str | None:
        if not self.path or not os.path.isfile(self.path):
            return "hexdbg not built; run `cargo build --release` in hexdbg/"
        return None


REGISTRY: dict[str, type[Adapter]] = {
    "netcoredbg": NetCoreDbg,
    "sharpdbg": SharpDbg,
    "hexdbg": HexDbg,
}


def arm_name(arm: dict, scenario: dict | None = None) -> str:
    """The name an arm is captured, dumped, paired and judged under.

    `adapter/framework`, except a hexdbg arm whose func-eval mode is not the engine
    default: that one is `hexdbg-<mode>/framework` (`hexdbg-always/net10.0`). The mode is
    part of the name, not a field beside it, because adjudications are keyed on the
    pairing's name: an arm in `always` under the default arm's name would be judged by
    every note written about `onRequest` and would re-open them all, and the reverse.
    Derived from the *resolved* mode (`HexDbg.func_eval`: the arm's, else the scenario's,
    else the default), so a scenario that moved its only hexdbg arm to another mode
    could not keep the old arm's judgements by accident either. The default arm's name is
    the name it has always had, so nothing recorded before this changes.
    """
    adapter = arm["adapter"]
    if adapter == "hexdbg":
        mode = HexDbg.func_eval(dict(scenario or {}, _arm=arm))
        if mode != HexDbg.DEFAULT_FUNC_EVAL:
            adapter = f"{adapter}-{mode}"
    return f"{adapter}/{arm['framework']}"


def get(name: str) -> Adapter:
    if name not in REGISTRY:
        known = ", ".join(sorted(REGISTRY))
        raise KeyError(f"unknown adapter {name!r}; known: {known}")
    return REGISTRY[name]()
