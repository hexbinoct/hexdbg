"""Fetch the CoreCLR debugging headers we need to get ICorDebug vtable order right.

Vtable layout is method declaration order, so these files are the source of truth for
the Rust arm's interface declarations. Kept out of the repo history (refs/ is ignored).

**Pinned since 2026-09-14.** This fetched from `dotnet/runtime/main` until then -- unpinned,
where both oracles are pinned to an exact commit so a judgement is attributable to a build.
The IDL is stable enough that nothing had gone wrong, which is precisely why it had not been
noticed: a vtable generated from a moving `main` and a vtable generated from the headers the
debuggee's runtime was built from are the same file right up until they are not, and the
failure mode is a call landing in the wrong slot. The pin lives in `tools/runtime_pin.py`,
shared with `tools/get_runtime_src.py` so there is one commit to bump.

The pin is recorded in `refs/coreclr-inc/PIN.txt` and checked on every run: change the pin
and the next run re-fetches, rather than sitting on headers from the old commit because the
files happen to exist.
"""
import pathlib
import urllib.request

import runtime_pin

FILES = ["cordebug.idl", "cor.h", "corhdr.h"]
OUT = pathlib.Path(__file__).resolve().parent.parent / "refs" / "coreclr-inc"
PIN_FILE = OUT / "PIN.txt"

OUT.mkdir(parents=True, exist_ok=True)

have_pin = PIN_FILE.read_text(encoding="utf-8").split()[0] if PIN_FILE.exists() else None
if have_pin is not None and have_pin != runtime_pin.COMMIT:
    print(f"pin changed {have_pin[:12]} -> {runtime_pin.COMMIT[:12]}; re-fetching")

for name in FILES:
    dest = OUT / name
    if dest.exists() and have_pin == runtime_pin.COMMIT:
        print(f"have  {name} ({dest.stat().st_size:,} bytes)")
        continue
    req = urllib.request.Request(
        runtime_pin.RAW_BASE + "src/coreclr/inc/" + name,
        headers={"User-Agent": "hexdbg-spike"},
    )
    with urllib.request.urlopen(req, timeout=60) as r:
        data = r.read()
    dest.write_bytes(data)
    print(f"fetch {name} ({len(data):,} bytes)")

PIN_FILE.write_text(
    f"{runtime_pin.COMMIT} {runtime_pin.TAG} runtime {runtime_pin.RUNTIME_VERSION}\n"
    "src/coreclr/inc, fetched by tools/fetch_idl.py. MIT (dotnet/runtime).\n",
    encoding="utf-8",
)
runtime_pin.check_installed()
