"""Dump full method signatures, in vtable order, for named interfaces.

Reads cordebug.idl by default; pass --cor to read cor.h instead (IMetaDataImport et al).
"""
import pathlib
import re
import sys

REFS = pathlib.Path(__file__).resolve().parent.parent / "refs" / "coreclr-inc"
args = [a for a in sys.argv[1:] if not a.startswith("--")]
src_file = REFS / ("cor.h" if "--cor" in sys.argv else "cordebug.idl")
text = src_file.read_text(encoding="utf-8", errors="replace")
text = re.sub(r"/\*.*?\*/", "", text, flags=re.S)
text = re.sub(r"//[^\n]*", "", text)


def body(src, start):
    depth, i = 0, start
    while i < len(src):
        if src[i] == "{":
            depth += 1
        elif src[i] == "}":
            depth -= 1
            if depth == 0:
                return src[start:i]
        i += 1
    return src[start:]


HEADS = [
    re.compile(r"\[\s*object\s*,.*?\]\s*interface\s+(?P<name>\w+)\s*:\s*(?P<base>\w+)\s*\{", re.S),
    re.compile(r"interface\s+(?P<name>\w+)\s*:\s*public\s+(?P<base>\w+)\s*\{", re.S),
]

found = {}
for pat in HEADS:
    for m in pat.finditer(text):
        found.setdefault(m.group("name"), (m.group("base"), body(text, m.end() - 1)))

for want in args:
    if want not in found:
        print(f"{want}: NOT FOUND in {src_file.name}")
        continue
    base, b = found[want]
    print(f"\n===== {want} : {base} =====")
    for i, m in enumerate(re.finditer(r"HRESULT\s+(?:STDMETHODCALLTYPE\s+)?(\w+)\s*\((.*?)\)\s*(?:PURE\s*)?;", b, re.S)):
        params = " ".join(m.group(2).split())
        print(f"  [{i:2}] {m.group(1)}({params})")
