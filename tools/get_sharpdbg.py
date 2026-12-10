"""Fetch and build MattParkerDev/sharpdbg — the second differential oracle (ROADMAP 6.1).

netcoredbg ships prebuilt binaries; sharpdbg does not publish a plain zip, so this clones
and builds. It is MIT (LICENSE.txt is carried in the clone); attribution is preserved by
recording the exact commit in `refs/sharpdbg-version.txt`, which difftest reports.

    python tools/get_sharpdbg.py            # clone if missing, check out PIN, then build
    python tools/get_sharpdbg.py --update   # move to upstream HEAD; then bump PIN to match

**Pinned since 2026-09-15.** Until then the clone was `--depth 1` of upstream HEAD and the
"pin" was `refs/sharpdbg-version.txt`, a per-machine, gitignored file a person was asked
to check by eye. That held on the developer boxes, where the checkout was made once and
kept, and it held in the container by luck: `ci_local.py --docker` clones the repo fresh
and runs this script every time, so the linux row was diffing against whatever upstream
HEAD was that day. Nothing had landed after the pin until 2026-09-14, when nine commits
did ("fix async stepping", "better tuple variable display"), and the next container run
came back red in four scenarios against a sharpdbg no other archive had ever seen. Same
gap `fetch_idl.py` closed the day before, same lesson: an oracle is evidence only when a
judgement is attributable to a build, and a build is a committed commit, not a file that
happens to exist. `--update` is the one deliberate way to move: it moves the checkout and
tells you to bump PIN, and until PIN is bumped a plain run moves it back.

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
# The oracle. Every recorded judgement on a sharpdbg pairing is against this commit
# ("⬆️ Bump version", 2026-12-07; re-pinned 2026-12-10 from 293d77f, 0.1.17 of 2026-09-02,
# 142 commits earlier). Bump it deliberately, with `--update`, and say so in NEXT.md: entries
# whose values move re-open by themselves, which is the point.
PIN = "c726bb2345d2314dcea43ad48eb20a4826138faa"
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
        sys.exit("dotnet not found on PATH; sharpdbg needs a .NET 11 SDK (beside the .NET 10 one)")

    if not os.path.isdir(os.path.join(DEST, ".git")):
        os.makedirs(os.path.dirname(DEST), exist_ok=True)
        run(["git", "clone", "--quiet", "--no-checkout", "--depth", "1", REPO, DEST])

    if args.update:
        run(["git", "fetch", "--depth", "1", "origin", "HEAD"], cwd=DEST)
        run(["git", "checkout", "--quiet", "--detach", "FETCH_HEAD"], cwd=DEST)
    else:
        # A shallow fetch of one commit by hash; GitHub allows it for any reachable commit.
        # This is also what puts a checkout that has drifted (an old `--update`, a stale
        # box) back on the pin, which the version file could only report after the fact.
        head = run(["git", "rev-parse", "--verify", "--quiet", "HEAD"], cwd=DEST).strip()
        if head != PIN:
            run(["git", "fetch", "--depth", "1", "origin", PIN], cwd=DEST)
            run(["git", "checkout", "--quiet", "--detach", PIN], cwd=DEST)

    described = run(["git", "log", "-1", "--format=%H %ad %s", "--date=short"],
                    cwd=DEST).strip()
    print("sharpdbg:", described)
    if not described.startswith(PIN):
        print(f"NOTE  sharpdbg is at {described[:12]}, NOT the pin {PIN[:12]}. Every recorded "
              f"judgement is against the pin; to make this the pin, set PIN in "
              f"tools/get_sharpdbg.py and record the bump in NEXT.md. A plain run moves it back.")

    # Build only the CLI. `dotnet build` at the root also builds the test projects, which
    # pull a second copy of the adapter and take noticeably longer for no benefit here.
    # From inside the clone, so that sharpdbg's own global.json chooses the SDK. Upstream has
    # targeted .NET 11 since 2026-11-06 and asks for SDK 11.0.100; this repo's global.json
    # keeps everything else (the corpus above all) on a .NET 10 SDK, and a build started
    # from the repo root would be given that one and fail with NETSDK1045.
    run(["dotnet", "build", os.path.join("src", "SharpDbg.Cli", "SharpDbg.Cli.csproj"),
         "-c", "Debug", "-v", "q", "--nologo"], cwd=DEST)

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
