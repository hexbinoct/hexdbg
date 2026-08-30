"""Print vtable method order (and base interface) for named ICorDebug interfaces.

Vtable slot order == declaration order in the IDL, so this is the source of truth for
the Rust arm's hand-declared interfaces. Usage: python tools/idl_vtable.py ICorDebug ...
"""
import pathlib
import re
import sys

IDL = pathlib.Path(__file__).resolve().parent.parent / "refs" / "coreclr-inc" / "cordebug.idl"
text = IDL.read_text(encoding="utf-8", errors="replace")

# strip comments so method-looking text inside them is never counted as a slot
text = re.sub(r"/\*.*?\*/", "", text, flags=re.S)
text = re.sub(r"//[^\n]*", "", text)

HEAD = re.compile(
    r"\[\s*object\s*,(?P<attrs>.*?)\]\s*interface\s+(?P<name>\w+)\s*:\s*(?P<base>\w+)\s*\{",
    re.S)
UUID = re.compile(r"uuid\s*\(\s*([0-9A-Fa-f\-]+)\s*\)")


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


ifaces = {}
for m in HEAD.finditer(text):
    b = body(text, m.end() - 1)
    uuid = UUID.search(m.group("attrs"))
    methods = re.findall(r"HRESULT\s+(\w+)\s*\(", b)
    ifaces[m.group("name")] = (m.group("base"), uuid.group(1) if uuid else "?", methods)

for want in sys.argv[1:]:
    if want not in ifaces:
        print(f"{want}: NOT FOUND")
        continue
    base, uuid, methods = ifaces[want]
    print(f"\n{want} : {base}   uuid({uuid})   {len(methods)} own slots")
    for i, name in enumerate(methods):
        print(f"  {i:2}  {name}")
