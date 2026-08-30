"""Fetch the CoreCLR debugging headers we need to get ICorDebug vtable order right.

Vtable layout is method declaration order, so these files are the source of truth for
the Rust arm's interface declarations. Kept out of the repo history (refs/ is ignored).
"""
import pathlib
import urllib.request

BASE = "https://raw.githubusercontent.com/dotnet/runtime/main/src/coreclr/inc/"
FILES = ["cordebug.idl", "cor.h", "corhdr.h"]
OUT = pathlib.Path(__file__).resolve().parent.parent / "refs" / "coreclr-inc"

OUT.mkdir(parents=True, exist_ok=True)
for name in FILES:
    dest = OUT / name
    if dest.exists():
        print(f"have  {name} ({dest.stat().st_size:,} bytes)")
        continue
    req = urllib.request.Request(BASE + name, headers={"User-Agent": "hexdbg-spike"})
    with urllib.request.urlopen(req, timeout=60) as r:
        data = r.read()
    dest.write_bytes(data)
    print(f"fetch {name} ({len(data):,} bytes)")
