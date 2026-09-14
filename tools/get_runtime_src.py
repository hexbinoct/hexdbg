"""Fetch `dotnet/runtime` source we need to *read*, pinned, shallow and sparse.

    python tools/get_runtime_src.py                 # fetch, or report what is already there
    python tools/get_runtime_src.py --force         # re-fetch from scratch
    python tools/get_runtime_src.py --grep RE       # grep the checkout, with the pin printed
    python tools/get_runtime_src.py --version 10.0.11 --grep RE   # read another box's patch

WHY THIS EXISTS. Until 2026-09-14 the only .NET source this project held was interface
*declarations* -- `refs/coreclr-inc` is `cor.h`, `cordebug.idl` and `corhdr.h`, 460K of
headers. Every question about what a CoreLib body *contains*, or what an ICorDebug method
really does when it fails, was answered by running the debugger and reading what came back.
That is the right instrument for "what is this program doing" and the wrong one for "what
does this method say". The cost was measured: `RuntimeHelpers.GetMethodTable` took about
fifteen minutes of instrumenting the engine and re-running a scenario to discover it was a
placeholder, and the fact is written in dotnet/runtime with a comment saying the JIT
replaces the body. It was a grep we could not do. Now it is one.

WHAT IT IS NOT. Source is for knowing what to *expect*; the harness is for confirming what
the program actually *does*. Some facts have no document -- "is System.Console loaded at
this stop" is a property of a running process, not of a file. And there is a discipline risk
worth stating plainly, because it is the whole reason this was deferred once: reading
runtime internals invites implementing against them, which is the opposite of what this
interpreter is for. **When a CoreLib body turns out to be a placeholder the JIT rewrites,
the right answer is to refuse and say so, not to reimplement what the JIT would have done.**

LICENCE. dotnet/runtime is MIT. Reading is fine; copying needs attribution, exactly the rule
`refs/netcoredbg` already carries. `vsdbg` stays out of scope on both counts: its EULA is not
MIT and it is not to be decompiled under any reading.

THE PIN. `tools/runtime_pin.py`, shared with `tools/fetch_idl.py`. It must match the runtime
the debuggee executes; reading a CoreLib that is not the CoreLib in the debuggee is its own
trap, and it is the kind that reads as certainty. The checkout records its pin in
`refs/runtime-version.txt` beside `refs/sharpdbg-version.txt`, and a pin change re-fetches.

AND THE BOXES DO NOT AGREE. win runs 10.0.1, osx 10.0.11, linux 10.0.12, and the suite has
already recorded a divergence caused by precisely that gap: `nc-nojmcasyncstepping` puts
`Thread.StartCallback()` at line 485 on macOS and 473 on Linux, because CoreLib moved
between those two patches. So one global pin is correct on one machine of three, and on the
others it hands back a body that is *nearly* the body running -- the worst kind of wrong for
a reference. `--version 10.0.11` fetches that patch into its own directory
(`refs/runtime-v10.0.11`) and every printed line names the tag, so the two can never be
mistaken for each other. The shared pin still governs what is *generated* (`bindings.rs`);
`--version` is for reading only.
"""

from __future__ import annotations

import argparse
import os
import pathlib
import shutil
import subprocess
import sys

import runtime_pin

ROOT = pathlib.Path(__file__).resolve().parent.parent
REFS = ROOT / "refs"

# The checkout for the shared pin. `--version X` puts its checkout in `refs/runtime-vX`
# instead, so the two can never be confused for one another -- see `resolve()`.
DEST = REFS / "runtime"
PIN_FILE = REFS / "runtime-version.txt"

# Sparse paths, and why each one earns its download.
#
#   src/libraries/System.Private.CoreLib  -- the portable half of CoreLib: the bodies the
#                              interpreter meets. M3b's `MethodSpec` work and the `Str`-field
#                              refusals in `Exception.Message` are questions about these.
#   src/coreclr/System.Private.CoreLib    -- **the CoreCLR half, and do not drop it.** The
#                              partials that carry the runtime-specific bodies live here, and
#                              so does the motivating case: `RuntimeHelpers.GetMethodTable`
#                              is declared in this tree, not in the libraries tree, and
#                              grepping only the libraries half finds its *callers* and not
#                              its body -- which reads exactly like "the method does not
#                              exist". Found the first time this script was run against a
#                              question it was built to answer.
#   src/coreclr/debug       -- the other side of every ICorDebug call we make: what the
#                              runtime's debugger services do when a method returns an
#                              HRESULT we did not expect.
SPARSE = [
    "src/libraries/System.Private.CoreLib",
    "src/coreclr/System.Private.CoreLib",
    "src/coreclr/debug",
]


def git(*args, check=True, capture=False):
    cmd = ["git", *args]
    return subprocess.run(
        cmd,
        check=check,
        cwd=str(ROOT),
        text=True,
        capture_output=capture,
        encoding="utf-8",
        errors="replace",
    )


def is_checkout() -> bool:
    """True only if DEST is itself a git work tree.

    Not `(DEST/".git").exists()`. Git discovery walks *up*: run `git -C refs/runtime
    rev-parse HEAD` when refs/runtime is not a repository and git happily answers with
    hexdbgProject's own HEAD, because hexdbgProject is a repository and refs/runtime is
    inside it. That is how a half-deleted checkout reported the project's commit as the
    runtime's pin. Ask where the work tree actually is and insist it is here.
    """
    done = git("-C", str(DEST), "rev-parse", "--show-toplevel", check=False, capture=True)
    if done.returncode != 0:
        return False
    return pathlib.Path(done.stdout.strip()).resolve() == DEST.resolve()


def current_commit() -> str | None:
    if not DEST.is_dir() or not is_checkout():
        return None
    done = git("-C", str(DEST), "rev-parse", "HEAD", check=False, capture=True)
    return done.stdout.strip() if done.returncode == 0 else None


def current_sparse() -> list[str]:
    """The paths the existing checkout actually has, so widening SPARSE re-fetches.

    Without this, adding a path to SPARSE leaves the old checkout in place and the new
    tree silently absent -- and an absent tree greps as "no such code", which is the one
    wrong answer this whole tool exists to prevent.
    """
    if not DEST.is_dir() or not is_checkout():
        return []
    done = git("-C", str(DEST), "sparse-checkout", "list", check=False, capture=True)
    return sorted(done.stdout.split()) if done.returncode == 0 else []


def _force_remove(func, path, _exc):
    """rmtree onerror: git writes its pack files read-only, and Windows means it."""
    import stat

    os.chmod(path, stat.S_IWRITE)
    func(path)


def fetch() -> None:
    if DEST.exists():
        shutil.rmtree(DEST, onerror=_force_remove)
    DEST.mkdir(parents=True)

    print(f"pin   {runtime_pin.TAG} ({runtime_pin.COMMIT[:12]}), runtime {runtime_pin.RUNTIME_VERSION}")
    git("-C", str(DEST), "init", "--quiet")
    git("-C", str(DEST), "remote", "add", "origin", runtime_pin.REPO)
    git("-C", str(DEST), "sparse-checkout", "init", "--cone")
    git("-C", str(DEST), "sparse-checkout", "set", *SPARSE)

    # Depth 1 at the tag, blobs on demand. The tag rather than the bare SHA because a
    # `fetch` of an arbitrary SHA depends on the server allowing it; the tag always works,
    # and the SHA is verified below, which is what the pin actually promises.
    print(f"fetch {runtime_pin.REPO} tag {runtime_pin.TAG} (shallow, sparse; a few minutes)")
    git("-C", str(DEST), "fetch", "--depth", "1", "--filter=blob:none", "origin", "tag", runtime_pin.TAG)
    git("-C", str(DEST), "checkout", "--quiet", runtime_pin.TAG)

    head = current_commit()
    if head != runtime_pin.COMMIT:
        print(f"ERROR {runtime_pin.TAG} resolved to {head}, not the pinned {runtime_pin.COMMIT}.")
        print("ERROR a tag moved, or the pin is wrong. Do not read this checkout until that is settled.")
        sys.exit(1)

    write_pin()


def write_pin() -> None:
    PIN_FILE.write_text(
        f"{runtime_pin.COMMIT} {runtime_pin.TAG} runtime {runtime_pin.RUNTIME_VERSION}\n"
        f"sparse: {' '.join(SPARSE)}\n"
        "dotnet/runtime, MIT. Read it; copying needs attribution. Fetched by "
        "tools/get_runtime_src.py.\n",
        encoding="utf-8",
    )


def report() -> None:
    files = sum(1 for p in DEST.rglob("*") if p.is_file() and ".git" not in p.parts)
    size = sum(p.stat().st_size for p in DEST.rglob("*") if p.is_file() and ".git" not in p.parts)
    print(f"have  {files:,} files, {size / 1e6:.0f} MB, at {runtime_pin.TAG}")
    for path in SPARSE:
        here = DEST / path
        mark = "ok " if here.is_dir() else "MISSING"
        print(f"  {mark} {path}")


def resolve(version: str) -> None:
    """Point this run at a runtime patch other than the shared pin.

    WHY THIS EXISTS. The three boxes are not on the same .NET patch -- win 10.0.1, osx
    10.0.11, linux 10.0.12 -- and the suite has already recorded a divergence caused by
    exactly that (`nc-nojmcasyncstepping`, where `Thread.StartCallback()` is at line 485 on
    macOS and 473 on Linux because CoreLib moved between 10.0.11 and 10.0.12). One global
    pin therefore makes this tool correct on one machine of three, and on the other two it
    would hand back a body that is *nearly* the body running, which is the worst kind of
    wrong for a reference. `--version 10.0.11` reads the CoreLib the Mac actually executes.

    The checkout goes in its own directory, and every line this tool prints names the tag,
    so a reading can never be quoted without the build it came from. The shared pin still
    governs `bindings.rs` and everything generated: this flag is for *reading*, not for
    changing what the project is built against.
    """
    global DEST, PIN_FILE

    tag = version if version.startswith("v") else "v" + version
    DEST = REFS / f"runtime-{tag}"
    PIN_FILE = REFS / f"runtime-version-{tag}.txt"

    done = subprocess.run(
        ["git", "ls-remote", "--tags", runtime_pin.REPO, f"refs/tags/{tag}"],
        capture_output=True, text=True, encoding="utf-8", errors="replace",
    )
    line = done.stdout.splitlines()[0].strip() if done.returncode == 0 and done.stdout.strip() else ""
    if not line:
        print(f"ERROR dotnet/runtime has no tag {tag}")
        print("ERROR `git ls-remote --tags https://github.com/dotnet/runtime.git \"v10.0.*\"` lists them")
        sys.exit(1)

    runtime_pin.TAG = tag
    runtime_pin.COMMIT = line.split()[0]
    runtime_pin.RUNTIME_VERSION = tag.lstrip("v")
    print(f"note  reading {tag} ({runtime_pin.COMMIT[:12]}), NOT the shared pin -- into {DEST.name}")


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--force", action="store_true", help="re-fetch even if the pin matches")
    ap.add_argument("--grep", metavar="RE", help="grep the checkout (git grep), pin printed first")
    ap.add_argument(
        "--version",
        metavar="X.Y.Z",
        help="read this runtime patch instead of the shared pin, into its own directory "
             "(the boxes are on different patches; see resolve())",
    )
    args = ap.parse_args()

    if shutil.which("git") is None:
        print("ERROR no `git` on PATH; this fetch is a sparse checkout, not a download")
        return 1

    if args.version:
        resolve(args.version)

    have = current_commit()
    if args.force or have != runtime_pin.COMMIT:
        if have is not None and have != runtime_pin.COMMIT:
            print(f"pin changed {have[:12]} -> {runtime_pin.COMMIT[:12]}; re-fetching")
        fetch()
    elif current_sparse() != sorted(SPARSE):
        # The pin still holds, only the view widened: git fills in the new trees against
        # the pack that is already here, so this is a small lazy blob fetch and not the
        # whole shallow clone again.
        print(f"sparse set changed; re-checking out {len(SPARSE)} path(s) at {runtime_pin.TAG}")
        git("-C", str(DEST), "sparse-checkout", "set", *SPARSE)
        write_pin()
    report()
    if not args.version:
        runtime_pin.check_installed()

    if args.grep:
        print(f"\ngrep  {args.grep!r} in {runtime_pin.TAG}\n")
        # git writes straight to the inherited stdout while Python buffers its own when
        # piped, so without this the pin line lands *after* the matches it is supposed to
        # qualify -- and a `| tail` then shows the answer with no build attached to it.
        sys.stdout.flush()
        # -n line numbers, -I skip binaries. Exit 1 from git grep means "no match", which
        # is an answer, not a failure.
        git("-C", str(DEST), "grep", "-n", "-I", "-E", args.grep, "--", *SPARSE, check=False)
    return 0


if __name__ == "__main__":
    sys.exit(main())
