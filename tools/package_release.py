"""Package this host's hexdbg build as a release archive: the adapter (debug info stripped),
dbgshim beside it, the licence notices, and CONFIGURATION.md -- what a DAP client other than
the VS Code extension needs (nvim-dap, Helix, Emacs dap-mode, any `debugServer`). One archive
per platform, named `hexdbg-<version>-<rid>.tar.gz` (`.zip` on Windows).

    cd hexdbg && cargo build --release
    python tools/package_release.py [--out DIR] [--check]

dbgshim (dotnet/diagnostics, MIT) comes from $HEXDBG_DBGSHIM, else the NuGet cache's
Microsoft.Diagnostics.DbgShim.<rid> package at the version tools/get_dbgshim.py pins (fetched
by it when missing) -- where the adapter itself looks
(crates/icordebug/src/shim.rs) -- and the adapter finds it beside itself once unpacked.

`--check` unpacks the archive into an empty folder and runs the unpacked adapter through a DAP
`initialize`, a launch of corpus/Basics and a disconnect, with HOME and NUGET_PACKAGES pointed
at an empty folder and HEXDBG_DBGSHIM unset, so only the archive's own dbgshim can serve.
Nothing is published from here.
"""

from __future__ import annotations

import argparse
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import zipfile
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
WIN = sys.platform == "win32"
EXE = "hexdbg.exe" if WIN else "hexdbg"
SHIM = "dbgshim.dll" if WIN else ("libdbgshim.dylib" if sys.platform == "darwin" else "libdbgshim.so")


def rid() -> str:
    arm = platform.machine().lower() in ("arm64", "aarch64")
    os_ = "win" if WIN else ("osx" if sys.platform == "darwin" else "linux")
    return f"{os_}-{'arm64' if arm else 'x64'}"


def version() -> str:
    text = (REPO / "hexdbg" / "Cargo.toml").read_text()
    m = re.search(r'^\s*version\s*=\s*"([^"]+)"', text, re.M)
    return m.group(1) if m else "0.0.0"


def find_shim(r: str) -> Path | None:
    """$HEXDBG_DBGSHIM, else the NuGet cache's package at the version get_dbgshim.py pins (the
    one every test ran with; a newer one in the cache is not taken over it), fetched by that
    script when it is missing."""
    explicit = os.environ.get("HEXDBG_DBGSHIM")
    if explicit and Path(explicit).is_file():
        return Path(explicit)
    sys.path.insert(0, str(REPO / "tools"))
    from get_dbgshim import VERSION

    pinned = Path.home() / ".nuget" / "packages" / f"microsoft.diagnostics.dbgshim.{r}" / VERSION / "runtimes" / r / "native" / SHIM
    if not pinned.is_file():
        subprocess.run([sys.executable, str(REPO / "tools" / "get_dbgshim.py"), "--rid", r], check=False)
    return pinned if pinned.is_file() else None


def shim_from(shim: Path, r: str) -> str:
    """The package and version, not the path it was copied from (a build machine's home)."""
    from get_dbgshim import VERSION

    if os.environ.get("HEXDBG_DBGSHIM") and Path(os.environ["HEXDBG_DBGSHIM"]) == shim:
        return "from HEXDBG_DBGSHIM"
    return f"Microsoft.Diagnostics.DbgShim.{r} {VERSION}"


NOTICE = """hexdbg {version} ({rid}), built from {commit}.

hexdbg is licensed under either of the MIT License or the Apache License, Version 2.0, at
your option (LICENSE-MIT and LICENSE-APACHE, in this archive).

{shim} is from the NuGet package {shim_from}, built from
https://github.com/dotnet/diagnostics and licensed under the MIT License, Copyright (c) .NET
Foundation and Contributors. The full text: https://github.com/dotnet/diagnostics/blob/main/LICENSE.TXT

Starting the adapter: CONFIGURATION.md, "Starting the adapter". A DAP client runs
`hexdbg --interpreter=vscode` (stdio) or connects to `hexdbg --server[=PORT]`.
"""


def build_archive(out: Path) -> Path:
    r = rid()
    adapter = REPO / "hexdbg" / "target" / "release" / EXE
    if not adapter.is_file():
        sys.exit(f"no {adapter}: run cargo build --release in hexdbg/ first")
    shim = find_shim(r)
    if shim is None:
        sys.exit(f"dbgshim ({SHIM}) not found: run python tools/get_dbgshim.py, or set HEXDBG_DBGSHIM")
    commit = subprocess.run(["git", "rev-parse", "--short", "HEAD"], cwd=REPO, capture_output=True, text=True).stdout.strip() or "unknown"
    name = f"hexdbg-{version()}-{r}"
    with tempfile.TemporaryDirectory() as tmp:
        stage = Path(tmp) / name
        stage.mkdir()
        shutil.copy2(adapter, stage / EXE)
        if not WIN and shutil.which("strip"):
            # The release profile keeps debug info for the engine's own backtraces.
            subprocess.run(["strip"] + (["--strip-debug"] if sys.platform != "darwin" else []) + [str(stage / EXE)], check=False)
        shutil.copy2(shim, stage / SHIM)
        shutil.copy2(REPO / "hexdbg" / "CONFIGURATION.md", stage / "CONFIGURATION.md")
        for licence in ("LICENSE-MIT", "LICENSE-APACHE"):
            shutil.copy2(REPO / licence, stage / licence)
        (stage / "NOTICE.txt").write_text(NOTICE.format(version=version(), rid=r, commit=commit, shim=SHIM, shim_from=shim_from(shim, r)))
        out.mkdir(parents=True, exist_ok=True)
        if WIN:
            archive = out / f"{name}.zip"
            with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as z:
                for f in stage.iterdir():
                    z.write(f, f"{name}/{f.name}")
        else:
            archive = out / f"{name}.tar.gz"
            with tarfile.open(archive, "w:gz") as t:
                t.add(stage, arcname=name)
    return archive


def dap(proc: subprocess.Popen, seq: int, command: str, arguments: dict) -> None:
    body = json.dumps({"seq": seq, "type": "request", "command": command, "arguments": arguments}).encode()
    proc.stdin.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
    proc.stdin.flush()


def read(proc: subprocess.Popen) -> dict:
    length = 0
    while True:
        line = proc.stdout.readline()
        if not line:
            raise EOFError("the adapter closed its output")
        line = line.strip()
        if not line:
            break
        if line.lower().startswith(b"content-length:"):
            length = int(line.split(b":")[1])
    return json.loads(proc.stdout.read(length))


def check(archive: Path) -> None:
    """Run the unpacked adapter with nothing else to find dbgshim from."""
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        if archive.suffix == ".zip":
            zipfile.ZipFile(archive).extractall(tmp)
        else:
            with tarfile.open(archive) as t:
                t.extractall(tmp, filter="data")
        unpacked = next(tmp.iterdir())
        home = tmp / "empty-home"
        home.mkdir()
        env = {k: v for k, v in os.environ.items() if k != "HEXDBG_DBGSHIM"}
        env.update(HOME=str(home), USERPROFILE=str(home), NUGET_PACKAGES=str(home / "nuget"))
        dll = REPO / "difftest" / "corpus" / "Basics" / "bin" / "Debug" / "net10.0" / "Basics.dll"
        if not dll.is_file():
            subprocess.run(["dotnet", "build", str(dll.parents[3]), "-f", "net10.0", "-v", "q", "--nologo"], check=True)
        proc = subprocess.Popen([str(unpacked / EXE), "--interpreter=vscode"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env)
        try:
            dap(proc, 1, "initialize", {"adapterID": "hexdbg"})
            dap(proc, 2, "launch", {"program": str(dll), "cwd": str(dll.parent), "stopAtEntry": True})
            dap(proc, 3, "configurationDone", {})
            seen = []
            while True:
                m = read(proc)
                seen.append(m)
                if m.get("type") == "response" and not m.get("success"):
                    sys.exit(f"check failed: {m.get('command')}: {m.get('message')}")
                if m.get("type") == "event" and m.get("event") == "stopped":
                    break
            dap(proc, 4, "disconnect", {"terminateDebuggee": True})
            print(f"check: the unpacked adapter launched Basics and stopped at its entry ({m['body'].get('reason')}), with only the archive's {SHIM}")
        except (EOFError, BrokenPipeError):
            proc.wait(timeout=10)
            sys.exit(f"check failed: the adapter exited ({proc.returncode}): {proc.stderr.read().decode(errors='replace').strip()}")
        finally:
            try:
                if proc.stdin:
                    try:
                        proc.stdin.close()
                    except BrokenPipeError:
                        pass
                proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                proc.kill()


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--out", default=str(REPO / "hexdbg" / "target" / "dist"), help="where the archive goes (default hexdbg/target/dist)")
    ap.add_argument("--check", action="store_true", help="unpack it and launch a program with only its own dbgshim")
    args = ap.parse_args()
    archive = build_archive(Path(args.out))
    print(f"{archive} ({archive.stat().st_size / 1e6:.1f} MB)")
    if args.check:
        check(archive)


if __name__ == "__main__":
    main()
