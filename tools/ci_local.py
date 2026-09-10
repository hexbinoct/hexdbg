"""Run the ROADMAP §6.4 matrix on hardware we own, instead of on hosted runners.

    python tools/ci_local.py --controls          # the differ's own negative controls
    python tools/ci_local.py --suite             # full suite, native, dumped for the axis
    python tools/ci_local.py --engine            # hexdbg + spike: build, test, clippy
    python tools/ci_local.py --all               # the three above, in that order
    python tools/ci_local.py --docker            # linux-x64 (or -arm64 on the M4) from a clean clone, in a container
    python tools/ci_local.py --crossdiff A B     # the platform axis, offline
    python tools/ci_local.py --pack DIR          # zip a capture archive to carry to the other machine
    python tools/ci_local.py --install-hook      # pre-push runs --controls

Why this exists rather than `.github/workflows/difftest.yml`:

  * **Cost.** One matrix fire is ten jobs, two of them macOS at a 10x minute multiplier
    and two Windows at 2x -- about 420 included minutes. The account allowance is 2,000 a
    month, so five pushes exhaust it, and on 2026-09-01 four commits did exactly that.
  * **Coverage was never the issue.** ROADMAP §0 names four targets and two machines cover
    all four: `win-x64` and `linux-x64` (Docker) here, `osx-arm64` and `linux-arm64`
    (Docker, native arm64) on the M4. ROADMAP D3 already assumed this -- "linux-arm64 is
    nearly free once osx-arm64 works and covers ... Docker-on-Apple-Silicon".
  * **A shared runner cannot answer a measured question at all.** ROADMAP §10.7 says so,
    and §8.3 requires a cold-booted machine (`tools/bench_ready.py`) for any number that
    decides something. CI was never eligible.
  * **It made the flake problem worse.** `difftest.yml` says flakes are handled by
    adjudication rather than retry, on purpose. A loaded shared runner produces more of
    the load-sensitive race already quarantined at about one run in seven, and every one
    of those costs a human triage pass.

What the hosted matrix genuinely gave us and this has to replace is **fresh-machine
verification**: a runner starts from nothing, so it proves `get_netcoredbg.py` and
`get_sharpdbg.py` still work from a bare checkout. A developer box has all of it cached
and would never notice a broken fetch path. `--docker` is that guarantee -- it clones the
repo *inside* the container rather than mounting it writable, so the fetch steps run
against a checkout that has never been built in.

The platform axis stays exactly as designed. `difftest.crossdiff` compares two `--dump`
archives offline; CI faked two machines with artifact upload, and we have two real ones.
Capture archives are gitignored (`difftest/.gitignore`), so `--pack` is how one crosses
between them.
"""

from __future__ import annotations

import argparse
import glob
import os
import platform
import shutil
import subprocess
import sys
import zipfile
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
DIFFTEST = REPO / "difftest"

# The container image for the linux row. Built once and reused; rebuilding it on every
# run would put an apt install and a sharpdbg source build in front of every suite.
# The row it gives is the daemon's architecture: linux-x64 on the office box, linux-arm64
# on the M4 (Docker Desktop runs arm64 containers natively there) -- `docker_rid()` names
# the image and the capture directory after it, so the two archives cannot collide.
IMAGE = "hexdbg-ci"


def docker_rid() -> str:
    """The ROADMAP §0 target the container is, from the daemon rather than the host."""
    probe = subprocess.run(["docker", "info", "--format", "{{.Architecture}}"],
                           capture_output=True, text=True)
    machine = probe.stdout.strip().lower()
    return "linux-arm64" if machine in ("aarch64", "arm64") else "linux-x64"
DOCKERFILE = REPO / "tools" / "ci_local.Dockerfile"


def host_rid() -> str:
    """The ROADMAP §0 target this machine is, in RID form.

    `run.py` stamps `_meta.json` with `sys.platform`-`platform.machine()`, which is the
    authoritative record inside an archive. This is the human-facing name used for the
    capture directory, so the two ends of a `crossdiff` are legible in a shell.
    """
    machine = platform.machine().lower()
    arch = "arm64" if machine in ("arm64", "aarch64") else "x64"
    if sys.platform == "win32":
        return f"win-{arch}"
    if sys.platform == "darwin":
        return f"osx-{arch}"
    return f"linux-{arch}"


def run(argv: list[str], cwd: Path, label: str) -> int:
    print(f"\n=== {label}")
    print(f"    $ {' '.join(argv)}")
    print(f"    ({cwd})", flush=True)
    return subprocess.call(argv, cwd=str(cwd))


def controls() -> int:
    """The differ's own negative controls. Seconds, pure python, no SDK and no debugger.

    Separate and first for the reason `difftest.yml` gives: a broken differ must never get
    to report a green suite. This is the only step cheap enough to sit on every push.
    """
    return run([sys.executable, "tests/test_diffing.py"], DIFFTEST, "negative controls")


def scenarios() -> list[str]:
    """Every scenario, globbed here rather than by a shell.

    PowerShell does not expand `scenarios/*.json` the way sh does, and this script has to
    behave identically on both machines.
    """
    found = sorted(glob.glob("scenarios/*.json", root_dir=str(DIFFTEST)))
    found += sorted(glob.glob("scenarios/ported/*.json", root_dir=str(DIFFTEST)))
    return found


def suite(dump: str | None) -> int:
    """The full suite on this host, dumped so it can be one end of the platform axis."""
    found = scenarios()
    if not found:
        print("no scenarios found; is difftest/scenarios populated?")
        return 1
    dump_dir = dump or f"captures-{host_rid()}"
    argv = [sys.executable, "-m", "difftest.run", *found, "--dump", dump_dir]
    code = run(argv, DIFFTEST, f"suite ({host_rid()}) -> difftest/{dump_dir}")
    if code == 0:
        print(f"\n    archive: {DIFFTEST / dump_dir}")
        print("    carry it to the other machine with --pack, then --crossdiff the pair.")
    return code


def engine() -> int:
    """What the hosted `spike` job asked, plus the engine's own tests.

    The spike job only ever asked whether the hand-built COM layer still compiles for each
    target ABI -- explicitly not a benchmark, since a shared runner cannot produce a number
    worth quoting (ROADMAP §10.7). Locally we can also run the engine's tests, which the
    hosted matrix never did.
    """
    steps = [
        (["cargo", "build", "--release"], REPO / "hexdbg", "hexdbg build"),
        (["cargo", "test"], REPO / "hexdbg", "hexdbg tests"),
        (["cargo", "build", "--release", "--manifest-path",
          "spike-s0/src/harness-rust/Cargo.toml"], REPO, "spike build"),
        (["cargo", "clippy", "--release", "--manifest-path",
          "spike-s0/src/harness-rust/Cargo.toml", "--", "-D", "warnings"], REPO,
         "spike clippy"),
    ]
    for argv, cwd, label in steps:
        code = run(argv, cwd, label)
        if code != 0:
            return code
    return 0


def docker(build_only: bool = False) -> int:
    """The linux row (x64 or arm64, whichever the daemon is), from a checkout that has never been built in.

    This is the one thing a developer box cannot give you: the container clones the repo
    from a read-only mount, so `get_netcoredbg.py` and `get_sharpdbg.py` run against a bare
    tree. A writable bind mount would reuse the host's `refs/` and `tools/netcoredbg/` and
    prove nothing -- and would write container-owned files into them besides.
    """
    if shutil.which("docker") is None:
        print("docker not found on PATH")
        return 1
    rid = docker_rid()
    image = f"{IMAGE}:{rid}"
    code = run(["docker", "build", "-f", str(DOCKERFILE), "-t", image, str(REPO / "tools")],
               REPO, f"build {image}")
    if code != 0 or build_only:
        return code
    script = (
        "set -e && "
        "git clone --quiet /src /work && "
        "cd /work && "
        "python3 tools/get_netcoredbg.py && "
        "python3 tools/get_sharpdbg.py && "
        "(cd hexdbg && cargo build --release) && "
        "cd difftest && "
        "python3 tests/test_diffing.py && "
        "python3 -m difftest.run scenarios/*.json scenarios/ported/*.json "
        f"--dump /out/captures-{rid}"
    )
    out = DIFFTEST / f"captures-{rid}"
    out.mkdir(parents=True, exist_ok=True)
    mounts = ["-v", f"{REPO}:/src:ro", "-v", f"{out}:/out/captures-{rid}"]
    # `DIFFTEST_DAP_LOG=DIR` on the host writes every arm's raw DAP exchange to DIR, the
    # way `difftest.run` does natively: the evidence an upstream report about a Linux-only
    # behaviour needs, and the container is the only place that behaviour happens.
    dap_log = os.environ.get("DIFFTEST_DAP_LOG")
    if dap_log:
        host_log = Path(dap_log).resolve()
        host_log.mkdir(parents=True, exist_ok=True)
        mounts += ["-v", f"{host_log}:/out/daplog", "-e", "DIFFTEST_DAP_LOG=/out/daplog"]
    return run(
        ["docker", "run", "--rm",
         # ptrace is how ICorDebug attaches inside a container; ROADMAP §0 calls this out
         # as the number one support question, so the local runner had better model it.
         "--cap-add=SYS_PTRACE",
         *mounts,
         image, "bash", "-lc", script],
        REPO, f"suite ({rid}, clean clone in container)")


def crossdiff(left: str, right: str) -> int:
    """The platform axis: each arm against ITSELF on another platform, offline."""
    return run([sys.executable, "-m", "difftest.crossdiff", left, right], DIFFTEST,
               f"crossdiff {left} vs {right}")


def pack(directory: str) -> int:
    """Zip a capture archive so it can cross between the office box and the M4.

    `difftest/.gitignore` ignores `captures-*/` -- 2-3 MB a run, taken rather than authored
    -- so git is not the transport for these and something has to be.
    """
    src = Path(directory)
    if not src.is_absolute():
        src = DIFFTEST / src
    if not src.is_dir():
        print(f"no such capture archive: {src}")
        return 1
    dest = src.with_suffix(".zip")
    with zipfile.ZipFile(dest, "w", zipfile.ZIP_DEFLATED) as z:
        for path in sorted(src.rglob("*")):
            if path.is_file():
                z.write(path, path.relative_to(src.parent))
    print(f"packed {src} -> {dest} ({dest.stat().st_size / 1_048_576:.1f} MB)")
    return 0


HOOK = """#!/bin/sh
# Installed by tools/ci_local.py --install-hook.
#
# Only the negative controls, deliberately. They are seconds of pure python and they carry
# the one guarantee worth having on every push: a broken differ never gets to report a
# green suite. The four-platform matrix is minutes and is a --suite / --docker decision,
# not something to pay for on every commit.
#
# Skip once with: git push --no-verify
#
# python3 first: a stock macOS has no `python`, and a hook that fails to find its
# interpreter blocks the push with one line that is easy to miss (it did, 2026-09-02).
if command -v python3 >/dev/null 2>&1; then exec python3 tools/ci_local.py --controls; fi
exec python tools/ci_local.py --controls
"""


def install_hook() -> int:
    hooks = REPO / ".git" / "hooks"
    if not hooks.is_dir():
        print(f"no hooks directory at {hooks}")
        return 1
    path = hooks / "pre-push"
    path.write_text(HOOK, encoding="utf-8", newline="\n")
    os.chmod(path, 0o755)
    print(f"installed {path}")
    print("  runs the negative controls before every push; bypass with --no-verify")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--controls", action="store_true",
                        help="the differ's own negative controls; seconds, no SDK")
    parser.add_argument("--suite", action="store_true",
                        help="full suite on this host, dumped for the platform axis")
    parser.add_argument("--engine", action="store_true",
                        help="hexdbg build + tests, spike build + clippy")
    parser.add_argument("--all", action="store_true",
                        help="--controls, --engine, --suite, in that order")
    parser.add_argument("--dump", metavar="DIR", default=None,
                        help="capture directory (default captures-<host rid>)")
    parser.add_argument("--docker", action="store_true",
                        help="linux suite from a clean clone inside a container; the row is the daemon's arch")
    parser.add_argument("--docker-build", action="store_true",
                        help="build the container image and stop")
    parser.add_argument("--crossdiff", nargs=2, metavar=("A", "B"),
                        help="compare two --dump archives; the platform axis")
    parser.add_argument("--pack", metavar="DIR",
                        help="zip a capture archive for transfer to the other machine")
    parser.add_argument("--install-hook", action="store_true",
                        help="install a pre-push hook that runs --controls")
    args = parser.parse_args(argv)

    if not any([args.controls, args.suite, args.engine, args.all, args.docker,
                args.docker_build, args.crossdiff, args.pack, args.install_hook]):
        parser.print_help()
        return 2

    if args.install_hook:
        return install_hook()
    if args.pack:
        return pack(args.pack)
    if args.crossdiff:
        return crossdiff(*args.crossdiff)
    if args.docker_build:
        return docker(build_only=True)
    if args.docker:
        return docker()

    print(f"host: {host_rid()}  ({sys.platform}-{platform.machine()})")
    if args.controls or args.all:
        if (code := controls()) != 0:
            return code
    if args.engine or args.all:
        if (code := engine()) != 0:
            return code
    if args.suite or args.all:
        if (code := suite(args.dump)) != 0:
            return code
    print("\nall requested steps passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
