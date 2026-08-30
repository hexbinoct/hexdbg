"""Adapter definitions — one per debugger under test.

ROADMAP 6.1 wants three of these: our engine, netcoredbg and sharpdbg. netcoredbg exists
today (tools/netcoredbg/, version 3.2.0-1092, the version ROADMAP 3 baselines against) and
speaks DAP via `--interpreter=vscode`, so it is the first oracle. The others slot in by
adding a class here; nothing else in the harness needs to know.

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
            "stopAtEntry": False,
            "justMyCode": True,
            "console": "internalConsole",
            "env": {},
        }

    def available(self) -> str | None:
        """Return None if usable, else a human-readable reason it is not."""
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


REGISTRY: dict[str, type[Adapter]] = {
    "netcoredbg": NetCoreDbg,
}


def get(name: str) -> Adapter:
    if name not in REGISTRY:
        known = ", ".join(sorted(REGISTRY))
        raise KeyError(f"unknown adapter {name!r}; known: {known}")
    return REGISTRY[name]()
