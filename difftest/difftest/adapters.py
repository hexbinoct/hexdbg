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
    """

    name = "hexdbg"

    def __init__(self, path: str | None = None):
        self.path = path or self._discover()

    @staticmethod
    def _discover() -> str | None:
        target = REPO_ROOT / "hexdbg" / "target"
        for profile in ("release", "debug"):
            for candidate in (target / profile / "hexdbg.exe", target / profile / "hexdbg"):
                if candidate.is_file():
                    return str(candidate)
        return shutil.which("hexdbg")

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


def get(name: str) -> Adapter:
    if name not in REGISTRY:
        known = ", ".join(sorted(REGISTRY))
        raise KeyError(f"unknown adapter {name!r}; known: {known}")
    return REGISTRY[name]()
