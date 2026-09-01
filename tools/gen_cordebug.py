"""Generate hexdbg's ICorDebug / IMetaData bindings from the CoreCLR headers.

    python tools/fetch_idl.py                      # once; refs/ is fetched, not committed
    python tools/gen_cordebug.py                   # writes hexdbg/crates/icordebug/src/bindings.rs
    python tools/gen_cordebug.py --check           # exit 1 if the committed file is stale

Vtable slot order is declaration order in `cordebug.idl` / `cor.h`, and a wrong slot is an
indirect call to the wrong function with nothing to catch it (WHY-RUST.md, "what this costs
us"). So the bindings are never typed by hand: this script reads the headers, emits one
`#[repr(C)]` vtable struct per interface with every slot typed from its signature, the IID,
the enums, the by-value structs, and a size assertion per vtable so a miscounted slot is a
compile error. `bindings.rs` is committed because `refs/` is not; the generator is the
source of truth and a hand edit to the output is a bug by definition.

Types the mapper does not know become `usize` slots marked `UNMAPPED` and are listed on
stderr, so coverage is visible rather than assumed. Add a mapping, re-run, commit both.
"""

from __future__ import annotations

import argparse
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
REFS = ROOT / "refs" / "coreclr-inc"
OUT = ROOT / "hexdbg" / "crates" / "icordebug" / "src" / "bindings.rs"

RUST_KEYWORDS = {
    "as", "break", "const", "continue", "crate", "else", "enum", "extern", "false", "fn",
    "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref",
    "return", "self", "Self", "static", "struct", "super", "trait", "true", "type", "unsafe",
    "use", "where", "while", "async", "await", "dyn", "abstract", "become", "box", "do",
    "final", "macro", "override", "priv", "typeof", "unsized", "virtual", "yield", "try",
}

# Scalar C types -> Rust. Anything ending in `*` or `[]` is handled by the pointer rules.
SCALARS = {
    "BOOL": "i32", "BYTE": "u8", "UCHAR": "u8", "USHORT": "u16", "SHORT": "i16",
    "WCHAR": "u16", "INT": "i32", "int": "i32", "LONG": "i32", "long": "i32",
    "UINT": "u32", "ULONG": "u32", "DWORD": "u32", "ULONG32": "u32", "UINT32": "u32",
    "INT32": "i32", "LONG32": "i32", "ULONG64": "u64", "UINT64": "u64", "LONG64": "i64",
    "INT64": "i64", "ULONGLONG": "u64", "LONGLONG": "i64", "SIZE_T": "usize",
    "UINT_PTR": "usize", "INT_PTR": "isize", "HRESULT": "Hresult", "float": "f32",
    "double": "f64", "CORDB_ADDRESS": "u64", "CORDB_REGISTER": "u64",
    "CORDB_CONTINUE_STATUS": "u32", "CONNID": "u32", "TASKID": "u64",
    "CorElementType": "u32", "VARIANT_BOOL": "i16", "GUID": "Guid", "IID": "Guid",
    "CLSID": "Guid", "mdToken": "u32", "mdScope": "usize", "DWORD_PTR": "usize",
    "OLECHAR": "u16", "char": "u8", "REFIID": "*const Guid", "REFGUID": "*const Guid",
    "REFCLSID": "*const Guid",
}

# Handles and opaque pointers that are declared as scalars in the headers.
OPAQUE_PTR = {
    "HANDLE": "*mut c_void", "HPROCESS": "*mut c_void", "HTHREAD": "*mut c_void",
    "HCORENUM": "*mut c_void", "PVOID": "*mut c_void", "LPVOID": "*mut c_void",
    "LPCVOID": "*const c_void", "LPWSTR": "*mut u16", "LPCWSTR": "*const u16",
    "LPSTR": "*mut u8", "LPCSTR": "*const u8", "PCCOR_SIGNATURE": "*const u8",
    "PCOR_SIGNATURE": "*mut u8", "MDUTF8CSTR": "*const u8", "UVCP_CONSTANT": "*const c_void",
    "LPDEBUG_EVENT": "*mut c_void", "LPSTARTUPINFOW": "*mut c_void",
    "LPPROCESS_INFORMATION": "*mut c_void", "LPSECURITY_ATTRIBUTES": "*mut c_void",
    "PSECURITY_ATTRIBUTES": "*mut c_void",
}

METADATA_IIDS = {
    # cor.h declares these with EXTERN_GUID; parsed below, listed here only as the set to
    # emit from that file.
    "IMetaDataImport", "IMetaDataImport2", "IMetaDataAssemblyImport", "IMetaDataDispenser",
    "IMetaDataDispenserEx", "IMetaDataTables", "IMetaDataInfo", "IMetaDataError",
    "IMetaDataEmit", "IMetaDataEmit2", "IMetaDataAssemblyEmit", "IMetaDataFilter",
    "IHostFilter", "IMapToken", "IMetaDataValidate", "IMetaDataTables2",
}

# Enums to take from corhdr.h. Everything in cordebug.idl is taken.
CORHDR_ENUMS = {
    "CorElementType", "CorTokenType", "CorTypeAttr", "CorFieldAttr", "CorMethodAttr",
    "CorMethodImpl", "CorParamAttr", "CorPropertyAttr", "CorEventAttr", "CorCallingConvention",
    "CorGenericParamAttr", "CorPinvokeMap", "CorAssemblyFlags", "CorLocalRefPreservation",
    "CorUnmanagedCallingConvention", "CorSerializationType", "CorILMethodFlags",
    "CorILMethodSect", "CorExceptionFlag", "CorSaveSize", "CorFileFlags", "CorManifestResourceFlags",
    "CorNativeType", "CorAttributeTargets", "CorTypeAttr", "CorOpenFlags", "CorFieldOffsets"
}


# ----------------------------------------------------------------------------- parsing

def strip_comments(text: str) -> str:
    """One pass, so a `/*` inside a `//` comment cannot pair with a `*/` pages later and
    swallow the code between (corhdr.h has exactly that, around CorElementType)."""
    out = []
    i, n = 0, len(text)
    while i < n:
        c = text[i]
        nxt = text[i + 1] if i + 1 < n else ""
        if c == "/" and nxt == "/":
            while i < n and text[i] != "\n":
                i += 1
        elif c == "/" and nxt == "*":
            end = text.find("*/", i + 2)
            i = n if end < 0 else end + 2
            out.append(" ")
        elif c == '"':
            j = i + 1
            while j < n and text[j] != '"':
                if text[j] == "\\":
                    j += 1
                j += 1
            out.append(text[i:j + 1])
            i = j + 1
        else:
            out.append(c)
            i += 1
    return "".join(out)


def strip_preprocessor(text: str) -> str:
    return "\n".join(line for line in text.splitlines() if not line.lstrip().startswith("#"))


def strip_cpp_quotes(text: str) -> str:
    return re.sub(r'cpp_quote\s*\(\s*"(?:[^"\\]|\\.)*"\s*\)', "", text)


def balanced(text: str, start: int, open_ch: str, close_ch: str) -> int:
    """Index just past the bracket that closes the one at `start`. Quotes are honoured
    because IDL annotations carry parentheses inside strings."""
    depth = 0
    i = start
    in_string = False
    while i < len(text):
        c = text[i]
        if in_string:
            if c == "\\":
                i += 1
            elif c == '"':
                in_string = False
        elif c == '"':
            in_string = True
        elif c == open_ch:
            depth += 1
        elif c == close_ch:
            depth -= 1
            if depth == 0:
                return i + 1
        i += 1
    raise ValueError("unbalanced brackets")


def strip_idl_attrs(param: str) -> tuple[str, set[str]]:
    """Remove `[in, out, size_is(...)]` from a parameter, returning the flags seen."""
    flags: set[str] = set()
    out = ""
    i = 0
    while i < len(param):
        if param[i] == "[":
            end = balanced(param, i, "[", "]")
            inner = param[i + 1:end - 1]
            if not inner.strip():
                # `BYTE signature[]` is an array parameter, not an attribute list.
                out += "[]"
                i = end
                continue
            for word in re.findall(r"\b(in|out|retval)\b", inner):
                flags.add(word)
            i = end
        else:
            out += param[i]
            i += 1
    return out, flags


def strip_sal(param: str) -> str:
    """cor.h carries SAL annotations like `_Out_writes_to_opt_(cchName, *pchName)`."""
    while True:
        m = re.search(r"\b_(?:In|Out|Inout|Ret|Field|Deref|Post|Pre|Check)\w*_(?=\s*\()", param)
        if not m:
            break
        end = balanced(param, m.end(), "(", ")")
        param = param[:m.start()] + param[end:]
    param = re.sub(r"\b_(?:In|Out|Inout|Ret|Field|Deref|Post|Pre|Check)\w*_\b", "", param)
    return param


def split_params(text: str) -> list[str]:
    """Split a parameter list on commas that are not inside brackets or quotes."""
    parts, depth, cur, in_string = [], 0, "", False
    for c in text:
        if in_string:
            cur += c
            if c == '"':
                in_string = False
            continue
        if c == '"':
            in_string = True
        elif c in "([":
            depth += 1
        elif c in ")]":
            depth -= 1
        if c == "," and depth == 0:
            parts.append(cur)
            cur = ""
        else:
            cur += c
    if cur.strip():
        parts.append(cur)
    return [p.strip() for p in parts if p.strip()]


class Param:
    def __init__(self, ctype: str, name: str, flags: set[str], is_array: bool):
        self.ctype = ctype
        self.name = name
        self.flags = flags
        self.is_array = is_array


class Method:
    def __init__(self, name: str, ret: str, params: list[Param]):
        self.name = name
        self.ret = ret
        self.params = params


class Iface:
    def __init__(self, name: str, base: str, iid: str | None, methods: list[Method], source: str):
        self.name = name
        self.base = base
        self.iid = iid
        self.methods = methods
        self.source = source


def parse_param(raw: str, idl: bool) -> Param:
    flags: set[str] = set()
    if idl:
        raw, flags = strip_idl_attrs(raw)
    raw = strip_sal(raw)
    raw = " ".join(raw.split())
    raw = raw.replace("far ", "")
    # `void const *` is `const void *`; `uint32_t` is what corhdr.h spells DWORD.
    raw = re.sub(r"^(\w+)\s+const\b", r"const \1", raw)
    raw = re.sub(r"\buint32_t\b", "UINT32", raw)
    raw = re.sub(r"\buint64_t\b", "UINT64", raw)
    raw = re.sub(r"\bint32_t\b", "INT32", raw)
    is_array = raw.endswith("[]")
    if is_array:
        raw = raw[:-2].strip()
    # Name is the last identifier if it is not part of the type; `void *` style has none.
    m = re.match(r"^(.*?)\s*(\**)\s*(\w+)?$", raw)
    ctype, stars, name = m.group(1).strip(), m.group(2), m.group(3)
    if name and (not ctype or ctype in ("const", "unsigned")):
        # e.g. `void **` where the regex ate the type as the name.
        ctype, name = (ctype + " " + name).strip(), None
    if name is None:
        # `LPCWSTR` alone, or `void *`.
        name = "arg"
    ctype = (ctype + stars).replace(" *", "*").replace("* ", "*")
    return Param(ctype, name, flags, is_array)


def parse_idl(text: str) -> tuple[list[Iface], dict[str, list[tuple[str, str]]], dict[str, list[tuple[str, str]]]]:
    text = strip_cpp_quotes(strip_preprocessor(strip_comments(text)))
    ifaces: list[Iface] = []
    head = re.compile(r"\[\s*(?P<attrs>[^\]]*?)\]\s*interface\s+(?P<name>\w+)\s*:\s*(?P<base>\w+)\s*\{", re.S)
    for m in head.finditer(text):
        attrs = m.group("attrs")
        if "object" not in attrs:
            continue
        uuid = re.search(r"uuid\s*\(\s*([0-9A-Fa-f\-]+)\s*\)", attrs)
        end = balanced(text, m.end() - 1, "{", "}")
        body = text[m.end():end - 1]
        methods = []
        for mm in re.finditer(r"HRESULT\s+(\w+)\s*\(", body):
            pend = balanced(body, mm.end() - 1, "(", ")")
            params = [parse_param(p, idl=True) for p in split_params(body[mm.end():pend - 1])]
            methods.append(Method(mm.group(1), "HRESULT", params))
        ifaces.append(Iface(m.group("name"), m.group("base"), uuid.group(1) if uuid else None, methods, "cordebug.idl"))

    enums = parse_enums(text)
    structs = parse_structs(text)
    return ifaces, enums, structs


def parse_enums(text: str) -> dict[str, list[tuple[str, str]]]:
    enums: dict[str, list[tuple[str, str]]] = {}
    for m in re.finditer(r"typedef\s+(?:\[[^\]]*\]\s*)?enum\s+(\w+)?\s*\{", text):
        end = balanced(text, m.end() - 1, "{", "}")
        body = text[m.end():end - 1]
        tail = re.match(r"\s*(\w+)\s*;", text[end:])
        name = tail.group(1) if tail else m.group(1)
        if not name:
            continue
        members = []
        for item in body.split(","):
            item = item.strip()
            if not item:
                continue
            if "=" in item:
                k, v = item.split("=", 1)
                members.append((k.strip(), v.strip()))
            else:
                members.append((item, None))
        enums[name] = members
    return enums


def parse_structs(text: str) -> dict[str, list[tuple[str, str]]]:
    structs: dict[str, list[tuple[str, str]]] = {}
    for m in re.finditer(r"typedef\s+struct\s+(\w+)?\s*\{", text):
        end = balanced(text, m.end() - 1, "{", "}")
        body = text[m.end():end - 1]
        tail = re.match(r"\s*(\w+)\s*;", text[end:])
        name = tail.group(1) if tail else m.group(1)
        if not name:
            continue
        fields = []
        for decl in body.split(";"):
            decl = " ".join(decl.split())
            if not decl:
                continue
            # `ULONG32 startOffset, endOffset;` declares two fields of one type.
            if "," in decl:
                head, *rest = [d.strip() for d in decl.split(",")]
                base = head.rsplit(" ", 1)[0]
                fields.append(head)
                fields.extend(f"{base} {r.lstrip('*')}" if not r.startswith("*") else f"{base}* {r.lstrip('*')}" for r in rest)
                continue
            fields.append(decl)
        structs[name] = fields
    return structs


def parse_cor_h(text: str) -> list[Iface]:
    text = strip_comments(text)
    iids = {
        m.group(1): m.group(2)
        for m in re.finditer(r"EXTERN_GUID\s*\(\s*IID_(\w+)\s*,\s*([^)]*)\)", text)
    }
    text = strip_preprocessor(text)
    ifaces = []
    for m in re.finditer(r"DECLARE_INTERFACE_\s*\(\s*(\w+)\s*,\s*(\w+)\s*\)\s*\{", text):
        name, base = m.group(1), m.group(2)
        end = balanced(text, m.end() - 1, "{", "}")
        body = text[m.end():end - 1]
        methods = []
        for mm in re.finditer(r"STDMETHOD(_)?\s*\(", body):
            hend = balanced(body, mm.end() - 1, "(", ")")
            head = body[mm.end():hend - 1]
            if mm.group(1):
                ret, mname = [s.strip() for s in head.split(",", 1)]
            else:
                ret, mname = "HRESULT", head.strip()
            pstart = body.index("(", hend)
            pend = balanced(body, pstart, "(", ")")
            params = [parse_param(p, idl=False) for p in split_params(body[pstart + 1:pend - 1])]
            methods.append(Method(mname, ret, params))
        iid = iids.get(name)
        ifaces.append(Iface(name, base, guid_from_extern(iid) if iid else None, methods, "cor.h"))
    return ifaces


def guid_from_extern(args: str) -> str:
    parts = [p.strip() for p in args.split(",")]
    d1, d2, d3 = (int(p, 16) for p in parts[:3])
    rest = [int(p, 16) for p in parts[3:11]]
    return f"{d1:08x}-{d2:04x}-{d3:04x}-{rest[0]:02x}{rest[1]:02x}-" + "".join(f"{b:02x}" for b in rest[2:])


# ----------------------------------------------------------------------------- mapping

class Mapper:
    def __init__(self, iface_names: set[str], enums: set[str], structs: set[str]):
        self.iface_names = iface_names
        self.enums = enums
        self.structs = structs
        self.unmapped: dict[str, list[str]] = {}

    def scalar(self, ctype: str) -> str | None:
        ctype = ctype.replace("const ", "").replace("unsigned ", "u").strip()
        if ctype in SCALARS:
            return SCALARS[ctype]
        if ctype in OPAQUE_PTR:
            return OPAQUE_PTR[ctype]
        if ctype.startswith("md") and ctype[2:3].isupper():
            return "u32"
        if ctype in self.enums:
            return "u32"
        if ctype in self.structs:
            return ctype
        return None

    def map(self, param: Param, where: str) -> str:
        ctype = param.ctype
        is_const = ctype.startswith("const ")
        base = ctype.rstrip("*")
        stars = len(ctype) - len(base)
        base = base.replace("const ", "").strip()
        if base in self.iface_names or base in ("IUnknown", "IStream", "IDispatch"):
            if stars == 0 and not param.is_array:
                return None
            # An interface pointer is a pointer whatever its depth; `*mut *mut c_void` for out.
            depth = stars + (1 if param.is_array else 0)
            return "*mut " * depth + "c_void"
        if base == "void":
            depth = stars + (1 if param.is_array else 0)
            if depth == 0:
                return None
            inner = "*const c_void" if is_const else "*mut c_void"
            return "*mut " * (depth - 1) + inner
        inner = self.scalar(base)
        if inner is None:
            self.unmapped.setdefault(ctype, []).append(where)
            return None
        depth = stars + (1 if param.is_array else 0)
        if depth == 0:
            return inner
        # `[in]`-only and const pointers are read by the callee; everything else may be written.
        first = "*const " if (is_const or (param.flags == {"in"})) else "*mut "
        if inner.startswith("*"):
            # A pointer to an opaque pointer, e.g. `HCORENUM *` -> `*mut *mut c_void`.
            return first + "*mut " * (depth - 1) + inner
        return first + "*mut " * (depth - 1) + inner


# ----------------------------------------------------------------------------- emit

def rust_name(name: str) -> str:
    return name + "_" if name in RUST_KEYWORDS else name


def guid_literal(uuid: str) -> str:
    parts = uuid.split("-")
    d1, d2, d3 = int(parts[0], 16), int(parts[1], 16), int(parts[2], 16)
    tail = bytes.fromhex(parts[3] + parts[4])
    return (f"Guid::new(0x{d1:08x}, 0x{d2:04x}, 0x{d3:04x}, ["
            + ", ".join(f"0x{b:02x}" for b in tail) + "])")


def emit(ifaces: list[Iface], enums: dict, structs: dict, corhdr_enums: dict) -> tuple[str, Mapper]:
    by_name = {i.name: i for i in ifaces}
    mapper = Mapper(set(by_name), set(enums) | set(corhdr_enums), set(structs))
    out: list[str] = []
    w = out.append

    w("//! ICorDebug, ICorDebugManagedCallback and IMetaData bindings.")
    w("//!")
    w("//! GENERATED by `tools/gen_cordebug.py` from `refs/coreclr-inc/{cordebug.idl,cor.h,corhdr.h}`.")
    w("//! Do not edit: vtable slot order is declaration order in the IDL, and a wrong slot is an")
    w("//! indirect call to the wrong function. Re-run the generator and commit the result.")
    w("//!")
    w("//! Every slot is typed from its IDL signature. Interface pointers are `*mut c_void`, on")
    w("//! both sides, and are wrapped by `ComPtr<I>` above this layer. `[in]`-only pointers are")
    w("//! `*const`; anything the callee may write is `*mut`. A slot whose type the generator could")
    w("//! not map is a `usize` marked `UNMAPPED`, which keeps the layout right and makes the call")
    w("//! impossible until someone maps it.")
    w("")
    w("#![allow(non_snake_case, non_camel_case_types, non_upper_case_globals, dead_code, clippy::all)]")
    w("")
    w("use std::ffi::c_void;")
    w("")
    w("use crate::com::{Guid, Hresult, IUnknownVtbl};")
    w("use crate::com_interface;")
    w("")

    # ---- enums
    w("// ------------------------------------------------------------------ enums")
    w("// C enums are `int`; they are `u32` here because every value in these headers is")
    w("// non-negative and several are bit masks.")
    w("")
    for source, table in (("cordebug.idl", enums), ("corhdr.h", corhdr_enums)):
        for name, members in table.items():
            w(f"/// {source}")
            w(f"pub type {name} = u32;")
            env: dict[str, int] = {}
            next_value = 0
            for k, v in members:
                if v is None:
                    value = next_value
                else:
                    v = " ".join(v.split())
                    try:
                        value = int(eval(v, {"__builtins__": {}}, dict(ALL_ENUM_VALUES)))  # noqa: S307
                    except Exception as exc:
                        print(f"enum {name}::{k} = {v}: not evaluated ({exc})", file=sys.stderr)
                        w(f"// {k} = {v}  (expression not evaluated)")
                        continue
                ALL_ENUM_VALUES[k] = value
                env[k] = value
                next_value = value + 1
                w(f"pub const {k}: {name} = 0x{value & 0xFFFFFFFF:x};")
            w("")

    # ---- structs
    w("// ------------------------------------------------------------------ structs")
    w("")
    for name, fields in structs.items():
        w("#[repr(C)]")
        w("#[derive(Clone, Copy, Debug)]")
        w(f"pub struct {name} {{")
        for decl in fields:
            p = parse_param(decl, idl=False)
            rt = mapper.map(p, f"struct {name}")
            if rt is None:
                rt = "usize /* UNMAPPED: " + p.ctype + " */"
            w(f"    pub {rust_name(p.name)}: {rt},")
        w("}")
        w("")

    # ---- interfaces
    w("// ------------------------------------------------------------------ interfaces")
    w("")
    # Emit in dependency order so a base vtable is defined before it is embedded.
    emitted: set[str] = set()

    def total_slots(i: Iface) -> int:
        n = len(i.methods)
        b = i.base
        while b in by_name:
            n += len(by_name[b].methods)
            b = by_name[b].base
        return n

    def emit_iface(i: Iface) -> None:
        if i.name in emitted:
            return
        if i.base in by_name:
            emit_iface(by_name[i.base])
        emitted.add(i.name)
        base_vtbl = f"{i.base}Vtbl" if i.base in by_name else "IUnknownVtbl"
        w(f"/// {i.source}: `{i.name} : {i.base}`, {len(i.methods)} own slot(s).")
        w("#[repr(C)]")
        w(f"pub struct {i.name}Vtbl {{")
        w(f"    pub base: {base_vtbl},")
        for m in i.methods:
            args = ["this: *mut c_void"]
            unmapped = None
            for p in m.params:
                rt = mapper.map(p, f"{i.name}::{m.name}")
                if rt is None:
                    unmapped = p.ctype
                    break
                args.append(f"{rust_name(p.name)}: {rt}")
            if unmapped is not None:
                w(f"    /// UNMAPPED parameter type `{unmapped}`; slot kept for layout.")
                w(f"    pub {m.name}: usize,")
                continue
            ret = "" if m.ret.strip() == "void" else " -> Hresult"
            sig = ", ".join(args)
            w(f"    pub {m.name}: unsafe extern \"system\" fn({sig}){ret},")
        w("}")
        n = total_slots(i)
        w(f"const _: () = assert!(std::mem::size_of::<{i.name}Vtbl>() == (3 + {n}) * std::mem::size_of::<usize>());")
        if i.iid:
            w(f"pub const IID_{i.name}: Guid = {guid_literal(i.iid)};")
            w(f"com_interface!({i.name}, {i.name}Vtbl, IID_{i.name});")
        else:
            w(f"// {i.name} has no IID in the headers; it is only ever reached through a base interface.")
            w(f"com_interface!({i.name}, {i.name}Vtbl, Guid::new(0, 0, 0, [0; 8]));")
        w("")

    for i in ifaces:
        emit_iface(i)

    return "\n".join(out) + "\n", mapper


ALL_ENUM_VALUES: dict[str, int] = {}


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default=str(OUT))
    ap.add_argument("--check", action="store_true", help="fail if the output would change")
    args = ap.parse_args()

    for f in ("cordebug.idl", "cor.h", "corhdr.h"):
        if not (REFS / f).is_file():
            print(f"missing {REFS / f}; run python tools/fetch_idl.py", file=sys.stderr)
            return 2

    idl_ifaces, enums, structs = parse_idl((REFS / "cordebug.idl").read_text(encoding="utf-8", errors="replace"))
    cor_ifaces = [i for i in parse_cor_h((REFS / "cor.h").read_text(encoding="utf-8", errors="replace"))
                  if i.name in METADATA_IIDS]
    corhdr_text = strip_preprocessor(strip_comments((REFS / "corhdr.h").read_text(encoding="utf-8", errors="replace")))
    corhdr_enums = {k: v for k, v in parse_enums(corhdr_text).items() if k in CORHDR_ENUMS}
    # corhdr.h also defines COR_FIELD_OFFSET, used by IMetaDataImport::GetClassLayout.
    for name, fields in parse_structs(corhdr_text).items():
        if name in ("COR_FIELD_OFFSET", "COR_SECATTR", "COR_NATIVE_LINK"):
            structs[name] = fields

    text, mapper = emit(idl_ifaces + cor_ifaces, enums, structs, corhdr_enums)

    if mapper.unmapped:
        print(f"{sum(len(v) for v in mapper.unmapped.values())} UNMAPPED slot(s):", file=sys.stderr)
        for ctype, where in sorted(mapper.unmapped.items()):
            print(f"  {ctype:32} {', '.join(where[:4])}{' …' if len(where) > 4 else ''}", file=sys.stderr)

    out = pathlib.Path(args.out)
    if args.check:
        current = out.read_text(encoding="utf-8") if out.is_file() else ""
        if current != text:
            print(f"{out} is stale; run python tools/gen_cordebug.py", file=sys.stderr)
            return 1
        print(f"{out} is up to date")
        return 0
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(text, encoding="utf-8", newline="\n")
    print(f"wrote {out}: {len(idl_ifaces)} IDL interfaces, {len(cor_ifaces)} metadata interfaces, "
          f"{len(enums) + len(corhdr_enums)} enums, {len(structs)} structs")
    return 0


if __name__ == "__main__":
    sys.exit(main())
