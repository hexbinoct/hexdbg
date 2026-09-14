"""The one place `dotnet/runtime` is pinned, shared by every tool that reads from it.

WHY THIS FILE EXISTS. Both oracles are pinned to an exact commit so a judgement is
attributable to a build (`refs/sharpdbg-version.txt`, `tools/get_netcoredbg.py`), but
`tools/fetch_idl.py` fetched from `main` for a year and nobody noticed, because the IDL is
stable enough that nothing went wrong. "Nothing has gone wrong yet" is not a pin. Every
tool that reads dotnet/runtime now reads this module, so there is exactly one commit to
bump and one place to record why.

WHAT THE PIN MUST MATCH. The runtime the suite's debuggees actually run on. Reading a
CoreLib that is not the CoreLib in the debuggee is its own trap, and it is the kind that
reads as certainty: the body you are looking at is not the body the process is executing.
`check_installed()` says so out loud when the box disagrees with the pin; it warns rather
than fails, because a fresh patch release on one machine is normal and the right response
is to bump the pin deliberately, not to have a tool refuse to run.

BUMPING IT. Change RUNTIME_VERSION, TAG and COMMIT together, re-run
`python tools/get_runtime_src.py --force` and `python tools/fetch_idl.py --force`, and say
in the commit message which runtime the box is on. `git ls-remote --tags
https://github.com/dotnet/runtime.git "v10.0.*"` lists the tags and their commits.
"""

import shutil
import subprocess

# The .NET runtime the corpus's net10.0 arm runs on, and the dotnet/runtime tag and commit
# for it. Verified 2026-09-14 on Windows: `dotnet --list-runtimes` reports exactly one
# 10.x, Microsoft.NETCore.App 10.0.1, and `git ls-remote --tags` resolves v10.0.1 to this
# commit (a lightweight tag, so the tag object *is* the commit).
RUNTIME_VERSION = "10.0.1"
TAG = "v10.0.1"
COMMIT = "138d5fe8f32e954a3a834be6360a834688130d4f"

# The corpus multi-targets net10.0;net9.0 (difftest/corpus/Directory.Build.props), so the
# net9.0 arm runs a different CoreLib. Nothing reads its source today; if a question ever
# turns out to be about the net9.0 arm specifically, fetch a second checkout rather than
# assuming the 10.x body answers it.
SECOND_ARM_VERSION = "9.0"

REPO = "https://github.com/dotnet/runtime.git"

#: Raw-content base for single-file fetches (tools/fetch_idl.py). Pinned to COMMIT, not to
#: a branch: raw.githubusercontent.com serves whatever `main` is at the moment of the
#: request, which is not a version anyone can quote in a judgement.
RAW_BASE = f"https://raw.githubusercontent.com/dotnet/runtime/{COMMIT}/"


def installed_runtimes():
    """`Microsoft.NETCore.App` versions this box has, newest string last. [] if no dotnet."""
    dotnet = shutil.which("dotnet")
    if dotnet is None:
        return []
    try:
        out = subprocess.run(
            [dotnet, "--list-runtimes"], capture_output=True, text=True, timeout=60
        ).stdout
    except (OSError, subprocess.SubprocessError):
        return []
    found = []
    for line in out.splitlines():
        parts = line.split()
        if len(parts) >= 2 and parts[0] == "Microsoft.NETCore.App":
            found.append(parts[1])
    return found


def check_installed(quiet=False):
    """Warn if the pinned runtime is not the one installed. True when they agree.

    Deliberately a warning. The failure this guards against is silent -- reading a body
    that is not the body running -- so it has to be said out loud; but a machine that has
    moved a patch release ahead is a normal Tuesday, and a tool that refuses to run on it
    would just get its pin bumped without anyone thinking about the diff.
    """
    installed = installed_runtimes()
    if not installed:
        if not quiet:
            print("note  no `dotnet` on PATH; cannot check the pin against this box")
        return False
    if RUNTIME_VERSION in installed:
        if not quiet:
            print(f"pin   runtime {RUNTIME_VERSION} ({TAG}), and this box runs it")
        return True
    same_major = [v for v in installed if v.split(".")[0] == RUNTIME_VERSION.split(".")[0]]
    print(
        f"WARN  pinned to runtime {RUNTIME_VERSION} ({TAG}), but this box has "
        f"{', '.join(same_major) or 'no ' + RUNTIME_VERSION.split('.')[0] + '.x'}."
    )
    print(
        "WARN  source read from the pin is NOT the source the debuggee executes. Bump the "
        "pin in tools/runtime_pin.py, or accept the mismatch knowingly."
    )
    return False
