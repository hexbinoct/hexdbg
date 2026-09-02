"""Fetch and build MattParkerDev/sharpdbg — the second differential oracle (ROADMAP 6.1).

netcoredbg ships prebuilt binaries; sharpdbg does not publish a plain zip, so this clones
and builds. It is MIT (LICENSE.txt is carried in the clone); attribution is preserved by
recording the exact commit in `refs/sharpdbg-version.txt`, which difftest reports.

    python tools/get_sharpdbg.py            # clone if missing, then build
    python tools/get_sharpdbg.py --update   # fetch the latest upstream commit first

Deliberately *not* `dotnet tool install --global SharpDbg.Cli`: a NuGet tool version is a
moving target and cannot be pinned to a commit in a way the harness can report next to a
divergence.
"""
import argparse
import os
import shutil
import subprocess
import sys

REPO = "https://github.com/MattParkerDev/sharpdbg.git"
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DEST = os.path.join(ROOT, "refs", "sharpdbg")
VERSION_FILE = os.path.join(ROOT, "refs", "sharpdbg-version.txt")


def run(argv, cwd=None):
    print("$", " ".join(argv))
    # utf-8, not the console code page: an upstream commit subject with an emoji in it
    # ("⬆️ Bump version", 0.1.17) made the cp1252 reader thread die and `stdout` None.
    result = subprocess.run(argv, cwd=cwd, capture_output=True, encoding="utf-8", errors="replace")
    if result.returncode != 0:
        sys.stdout.write(result.stdout)
        sys.stderr.write(result.stderr)
        sys.exit(f"failed ({result.returncode}): {' '.join(argv)}")
    return result.stdout


def main():
    # The same subject then has to be printed; a Windows console defaults to a code page
    # that cannot.
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(encoding="utf-8", errors="replace")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--update", action="store_true",
                        help="pull the latest upstream commit before building")
    args = parser.parse_args()

    if not shutil.which("git"):
        sys.exit("git not found on PATH")
    if not shutil.which("dotnet"):
        sys.exit("dotnet not found on PATH; sharpdbg needs the .NET 10 SDK")

    if not os.path.isdir(os.path.join(DEST, ".git")):
        os.makedirs(os.path.dirname(DEST), exist_ok=True)
        run(["git", "clone", "--depth", "1", REPO, DEST])
    elif args.update:
        run(["git", "fetch", "--depth", "1", "origin", "HEAD"], cwd=DEST)
        run(["git", "reset", "--hard", "FETCH_HEAD"], cwd=DEST)

    described = run(["git", "log", "-1", "--format=%H %ad %s", "--date=short"],
                    cwd=DEST).strip()
    print("sharpdbg:", described)

    # Build only the CLI. `dotnet build` at the root also builds the test projects, which
    # pull a second copy of the adapter and take noticeably longer for no benefit here.
    run(["dotnet", "build", os.path.join(DEST, "src", "SharpDbg.Cli", "SharpDbg.Cli.csproj"),
         "-c", "Debug", "-v", "q", "--nologo"])

    exe = None
    for root, _, files in os.walk(os.path.join(DEST, "artifacts", "bin", "SharpDbg.Cli")):
        for name in files:
            if name.lower() in ("sharpdbg.cli.exe", "sharpdbg.cli"):
                candidate = os.path.join(root, name)
                if os.access(candidate, os.X_OK) or name.lower().endswith(".exe"):
                    exe = candidate
    if not exe:
        sys.exit("built, but no SharpDbg.Cli executable found under artifacts/bin")

    with open(VERSION_FILE, "w", encoding="utf-8") as handle:
        handle.write(described + "\n")
    print("EXE:", exe)
    print("version recorded in", VERSION_FILE)


if __name__ == "__main__":
    main()
