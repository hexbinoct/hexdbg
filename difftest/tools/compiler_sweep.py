"""The C# compiler as an oracle for the evaluator's primitive layer.

    python tools/compiler_sweep.py                 # both sets: operators, then the rest
    python tools/compiler_sweep.py --set operators  # one set
    python tools/compiler_sweep.py --show 10        # up to 10 rows per difference class

Generates C# expressions over primitive constants (every pair of 16 constants under 12
binary operators; unary operators, casts, string concatenation, `?:` over every pair, and
lifted operators over `T?`), compiles each one with the .NET SDK on this box -- a line the
compiler refuses is that expression's CS error, one that compiles is run and prints the
expression's *static* type (`typeof(T)` of a generic lambda, so `int?` stays `int?` and a
`?:` with no natural type is CS0173, not target-typed) and its value -- then evaluates the
same text in hexdbg (`engine/tests/compiler_sweep.rs`, ignored, run with `--ignored`) and
prints every disagreement, grouped by class.

A row where C# answers and hexdbg *refuses* (a sentence, not a CS code) is listed as
`refused` -- a gap the evaluator states, not a wrong answer -- and does not fail the run.
Two classes are **expected** and printed apart: CS0220/CS0221 (a constant that overflows in
a checked context) -- hexdbg folds constants unchecked, deliberately (EVALUATOR.md, "the
deliberate divergence"); and an out-of-range `unchecked` conversion of a floating constant to
an integral type, which C# leaves unspecified (Roslyn folds it to 0, the runtime saturates).

Built 2026-11-02, when it found `?:` typed by binary promotion, `&`/`|`/`^` over a lifted
operand with no value accepting `float`, and a lifted ambiguity reported as CS0019. It is a
tool, not a gate: run it after changing `eval/primitive.rs` or `eval/fold.rs`.

The `params` set (2026-11-13) is overload resolution rather than arithmetic: a `params`
parameter in its normal and its expanded form, over `corpus/Extensions/Params.cs`, which
this tool compiles beside its own expressions so both sides read one text. Run it (and
`strings`, which holds CoreLib's `params` methods) after changing `eval/binder.rs`'s
`resolve_overload`, `better` or `bind`.

The `stack` set (2026-11-13) is the interpreter's `localloc`: methods over `stackalloc`
memory in `corpus/Extensions/Stackalloc.cs`, compiled by both sides, under `never`. Some of
its rows are *meant* to be refused -- memory read before it is written in a method that does
not zero its locals, a pointer that leaves its block or outlives its frame -- and what the
compiled program prints for those is whatever the stack held, so only a hexdbg *answer* that
differs is a finding. Run it (and `strings`) after changing `cil/src/interp.rs`'s pointers.
"""

from __future__ import annotations

import argparse
import itertools
import json
import re
import subprocess
import sys
import tempfile
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]

LITERALS = ["(sbyte)-3", "(byte)200", "(short)-300", "(ushort)60000", "-7", "7u", "-9L", "9UL", "'c'",
            "1.5f", "2.25", "3.5m", "true", "(byte)3", "2", "(ushort)2"]
MORE = ["0.1f", "1e20", "-0.0", "(float)1/3", "1.0/3", "3m/7"]
TYPES = ["sbyte", "byte", "short", "ushort", "int", "uint", "long", "ulong", "char", "float", "double", "decimal", "bool"]
OPERATORS = ["+", "-", "*", "/", "%", "&", "|", "^", "<<", ">>", "==", "<"]


def operators() -> list[str]:
    return [f"{a} {op} {b}" for a, b in itertools.product(LITERALS, LITERALS) for op in OPERATORS]


def the_rest() -> list[str]:
    out = []
    base = LITERALS[:13] + MORE
    for a in base:
        out += [f"{u}({a})" for u in ["-", "~", "!", "+"]]
        out += [f"({t})({a})" for t in TYPES] + [f"unchecked(({t})({a}))" for t in TYPES]
        out += [f'"s" + ({a})', f'({a}) + "s"']
    out += [f"true ? {a} : {b}" for a, b in itertools.product(LITERALS[:14], LITERALS[:14])]
    for t in ["int", "long", "double", "decimal", "bool", "byte"]:
        for a in LITERALS[:14]:
            for op in ["+", "==", "<", "&", "|"]:
                out += [f"(({t}?)null) {op} {a}", f"{a} {op} (({t}?)null)", f"(({t}?)default({t})) {op} {a}"]
    return list(dict.fromkeys(out))


LOCALS = ["vsb", "vb", "vs", "vus", "vi", "vu", "vl", "vul", "vc", "vf", "vd", "vm", "vt", "vz", "vmax", "vni", "vsi", "vnd"]
# The same locals `corpus/Extensions` declares at its `main` stop, declared again on the
# compiler's side so the text means the same thing in both.
LOCAL_DECLARATIONS = """sbyte vsb = -3; byte vb = 200; short vs = -300; ushort vus = 60000; int vi = -7; uint vu = 7;
long vl = -9; ulong vul = 9; char vc = 'c'; float vf = 1.5f; double vd = 2.25; decimal vm = 3.5m;
bool vt = true; int vz = 0; int vmax = int.MaxValue; int? vni = null; int? vsi = 7; double? vnd = null;
"""


def locals_set() -> list[str]:
    """Operands that are not constants: no constant conversion, the runtime's unchecked
    arithmetic and its DivideByZeroException."""
    out = [f"{a} {op} {b}" for a, b in itertools.product(LOCALS, LOCALS) for op in OPERATORS]
    out += [f"{a} {op} {b}" for a in LOCALS for b in ["2", "1u", "0", "1.5", "'a'"] for op in ["+", "/", "%", "&", "<<", "=="]]
    out += [f"true ? {a} : {b}" for a, b in itertools.product(LOCALS, LOCALS)]
    out += [f"{a} ?? {b}" for a in ["vni", "vsi", "vnd"] for b in LOCALS + ["5", "null"]]
    out += [f"{u}{a}" for a in LOCALS for u in ["-", "~", "!"]] + [f"({t}){a}" for a in LOCALS for t in TYPES]
    return list(dict.fromkeys(out))


def calls_set() -> list[str]:
    """Overload resolution over CoreLib methods with primitive arguments: which overload C#
    picks (the answer's type says), its value, or why none applies."""
    plain = [v for v in LOCALS if v not in ("vz", "vmax")]
    out = [f"Math.{m}({a}, {b})" for m in ["Max", "Min"] for a, b in itertools.product(plain, plain)]
    out += [f"Math.{m}({a})" for m in ["Abs", "Sign"] for a in plain]
    out += [f"{a}.CompareTo({b})" for a, b in itertools.product(plain, plain)]
    out += [f"{a}.Equals({b})" for a, b in itertools.product(plain, plain)]
    out += [f"{a}.ToString()" for a in plain] + [f"{a}.GetHashCode()" for a in plain]
    out += [f"Convert.{m}({a})" for m in ["ToInt32", "ToDouble", "ToString", "ToBoolean", "ToChar"] for a in plain]
    out += [f"Math.Max({a}, 2)" for a in plain] + [f"Math.Max(2, {a})" for a in plain] + [f"Math.Round({a})" for a in plain]
    return list(dict.fromkeys(out))


def strings_set() -> list[str]:
    """Strings and chars: CoreLib's string and char methods, parsing, formatting with format
    strings, interpolation, equality -- what a watch over text most often asks."""
    strs = ['"abc"', '""', '"Hello, World"', '"  pad  "', '"12"', '"-7.5"', '"a,b,,c"']
    out = []
    for t in strs:
        out += [f"{t}.Length", f"{t}.ToUpper()", f"{t}.Trim()", f"{t}.Contains(\"b\")", f"{t}.IndexOf('b')",
                f"{t}.StartsWith(\"a\")", f"{t}.Replace(\"a\", \"x\")", f"{t}.Split(',').Length", f"string.IsNullOrEmpty({t})",
                f"{t} == \"abc\"", f"{t} + vi", f"{t}.Substring(0)", f"{t}.PadLeft(8, '*')", f"{t}.CompareTo(\"b\")",
                f"string.Concat({t}, {t})", f"{t}.ToCharArray().Length", f"{t}.EndsWith(\"c\")", f"{t}.LastIndexOf(\"l\")"]
    out += [f"int.Parse({t})" for t in ['"12"', '"-7"', '"x"']] + [f"double.Parse({t}, System.Globalization.CultureInfo.InvariantCulture)" for t in ['"-7.5"', '"1e3"']]
    out += [f"{a}.ToString({f})" for a in ["vi", "vl", "vd", "vf", "vm", "vb"] for f in ['"X"', '"N2"', '"F3"', '"E2"', '"0.00"', '"D5"', '"P1"']]
    out += [f"$\"{{{a}}}\"" for a in LOCALS] + [f"$\"{{{a}:F1}}\"" for a in ["vd", "vf", "vm", "vi"]]
    out += [f"char.{m}({c})" for m in ["IsDigit", "IsLetter", "IsUpper", "ToUpper", "IsWhiteSpace"] for c in ["vc", "'7'", "' '", "'Q'"]]
    out += [f"string.Format(\"{{0}}-{{1}}\", {a}, {b})" for a, b in [("vi", "vd"), ("vm", "vc"), ("vt", "vni")]]
    out += [f"string.Join(\",\", {a}, {b})" for a, b in [("vi", "vd"), ("\"x\"", "vc")]]
    out += [f"{a}.ToString()" for a in ["vd", "vf", "vm", "vc", "vt", "vul", "vsb"]] + ["(1.0/3).ToString()", "(0.1f + 0.2f).ToString()", "(1e20).ToString()", "double.NaN.ToString()"]
    out += corelib_params()
    return list(dict.fromkeys(out))


# The collections `corpus/Extensions` declares at its `main` stop for the `params` set, declared
# again on the compiler's side (the methods themselves are one file, compiled by both).
PARAMS_DECLARATIONS = """int[] pints = { 4, 5, 6 }; string[] pwords = { "a", "b", "c" }; object[] pobjects = { 1, "two", null };
int[] pnone = null; var basket = new Basket(10); object pboxed = pwords; object[] pzeros = { 0, false, 0.0, null, 'z' };
"""


def params_set() -> list[str]:
    """A `params` parameter in its normal and its expanded form (C# section 12.6.4.2), over
    `corpus/Extensions/Params.cs`: which form applies, which overload is better, and what
    the method is handed. Each method answers what it received. Under `never`: gathering the
    arguments makes no call in the program."""
    g = "Gather."
    out = []
    # One method, both forms; the traps: the array itself, null, nothing, one argument that is
    # itself an array, an element that needs converting, one that does not convert.
    for m in ["Count", "Sum"]:
        out += [f"{g}{m}({a})" for a in ["", "1", "1, 2, 3", "pints", "vi", "vi, vb, vs", "vsb, vc", "vl", "1, vl", '"a"', "pwords", "vni", "vsi",
                                        "pints, pints", "pints, 1", "1.5", "2 + 3, vi * 2", "pints[0], pints[2]", "pints.Length", "basket"]]
    out += [f"{g}Count({a})" for a in ["null", "pnone", "null, null", "(int[])null", "default"]]
    out += [f"{g}Total({a})" for a in ["", "1", "vi, vl", "vu, vi", "vul", "vl, vul", "vc, vsb", "vd", "1, 2L, vs", "pints", "long.MaxValue, 1"]]
    out += [f"{g}Bytes({a})" for a in ["", "1, 2", "vb, vb", "vi", "256", "200, 100", "vb, 1", "vc", "-1"]]
    for m in ["Objects", "Kind"]:
        out += [f"{g}{m}({a})" for a in ["", "1", '1, "a", null', "pints", "pwords", "pobjects", "null", "pnone", "vi", "vl", "vd, vi", '"s"', "pints, pwords",
                                        "pwords, pwords", "pwords, 1", "vni", "vsi", "null, null", "pboxed", "(object)pwords", "basket", "vc, vm"]]
    # No `params`: the type tests `Kind` answers by, on the program's values and the evaluation's.
    out += [f"{g}KindOf({a})" for a in ["pwords[0]", "pints", "pwords", '"s"', "1", "vl", "basket", "pobjects[1]", "pobjects[2]", "null", "pboxed", "vd"]]
    # A box is never null, whatever it holds: elements of the program's `object[]` that are
    # boxed zeros, tested by a branch on the reference (`?.`, `is not null`).
    for m in ["Present", "FirstText", "Kind"]:
        out += [f"{g}{m}({a})" for a in ["pzeros", "pobjects", "0", "0, false, null", "false", "0.0, 1", "vz", "pzeros[0]", "pzeros[1], pzeros[2]", "pzeros[3]", "pzeros[4]"]]
    out += [f"{g}Words({a})" for a in ['","', '",", "a"', '"--", "a", "b"', '",", pwords', '",", null', '",", 1', "pwords", '",", pwords, pwords', 'null, "a"']]
    # Overload sets: one rule of betterness each.
    out += [f"{g}Pick({a})" for a in ["", "1", "1, 2", "pints", "vi", "vb", "vl", "null", "vni"]]
    out += [f"{g}Wide({a})" for a in ["", "1", "1, 2", "pints", "vi", "vb", "vl", '"s"', "null", "vd", "vni", "pwords", "vi, vl"]]
    out += [f"{g}Tell({a})" for a in ['"x"', '"x", 1', '"x", 1, 2', '"x", pwords', '"x", pobjects', '"x", pints', '"x", null', '"x", "y"', '"x", vni', "1", '"x", pboxed']]
    out += [f"{g}More({a})" for a in ["", "1", "1, 2", "1, 2, 3", "pints", "1, pints", "vi", "vb, vi", "vl", "null", "1, null"]]
    out += [f"{g}Mixed({a})" for a in ["", "1", "1, 2", "vl", "vi, vl", "vl, 1", "vu", "vb, vs", "pints", "vul", "null", "vc", "vd"]]
    out += [f"{g}Len({a})" for a in ["", "1", "1, 2, 3", "pints", "pwords", '"a", "b"', '1, "a"', "vi, vl", "vd", "null", "pints, pints", "vi, vi", "vb, vb, vb"]]
    out += [f"{g}Len<object>({a})" for a in ["", '1, "a"', "pwords", "pints", "null"]] + [f"{g}Len<int>({a})" for a in ["", "1, 2", "vb", "pints", "vl"]]
    out += [f"{g}After({a})" for a in ["1", "1, 2", "1, 2, 3", '"a", "b"', "1, pints", "vi, vi, vi", '"a", pwords', "vl, vl"]]
    # C# 13's params spans.
    for m in ["Ros", "Spans"]:
        out += [f"{g}{m}({a})" for a in ["", "1", "1, 2, 3", "pints", "vi, vb", "vl", "null", "pints, 1", "pwords", "vsi"]]
    out += [f"{g}Chars({a})" for a in ["", "'a'", "'a', 'b'", "vc, vc, vc", '"abc"', "vi", "1"]]
    out += [f"{g}RosObjects({a})" for a in ["", "1", '1, "a", null', "pints", "pwords", "pobjects", "null", "vi, vd", "pints, pwords", "pboxed"]]
    for m in ["Both", "Three"]:
        out += [f"{g}{m}({a})" for a in ["", "1", "1, 2", "pints", "vi", "vb, vi", "vl", "null", "pnone"]]
    out += [f"{g}BothObjects({a})" for a in ["", "1", '1, "a"', "pints", "pwords", "pobjects", "null", "vi", '"s"', "pboxed", "pwords, pwords"]]
    out += [f"{g}Listed({a})" for a in ["", "1, 2", "pints"]]
    # An extension method's receiver, an instance method's `this`.
    out += [f"{r}.Extra({a})" for r in ['"abc"', "pwords[1]"] for a in ["", "1", "1, 2", "pints", "vi, vb", '"a"', "null"]]
    out += [f"Gather.Extra({a})" for a in ['"abc"', '"abc", 1, 2', '"abc", pints']]
    out += [f"basket.Add({a})" for a in ["", "1", "1, 2, 3", "pints", "vi, vb", "vl", "null", "basket"]]
    # A call's answer as an argument, and a params call as an operand.
    out += ["Gather.Sum(Gather.Sum(1, 2), Gather.Count())", "Gather.Sum(1, 2) + Gather.Sum(pints)", "Gather.Count(Gather.Count(pints), 2)",
            "Gather.Sum(1, 2) > 2 ? Gather.Count() : Gather.Count(1)", "Gather.Kind(Gather.Sum(1), 2)", "Gather.Kind(Gather.Total(1), 2)"]
    return list(dict.fromkeys(out))


def corelib_params() -> list[str]:
    """CoreLib's own `params` methods, in the `strings` set (under `always`): the array
    overloads, and the `params ReadOnlySpan<T>` ones .NET 9 added beside them."""
    return ['"a,b;c".Split(\',\', \';\').Length', '"a b".Split().Length', '"a,b".Split(\',\')[1]', '"a,b;c d".Split(\',\', \';\', \' \').Length',
            '"xxabxx".Trim(\'x\')', '"xyabyx".Trim(\'x\', \'y\')', '"xyab".TrimStart(\'x\', \'y\')', '"abxy".TrimEnd(\'x\', \'y\')', '" ab ".Trim()',
            'string.Join(",", 1, 2, 3)', 'string.Join(",", "a", "b")', 'string.Join(",", "a")', 'string.Join(",", vi)', 'string.Join(",")',
            'string.Join("-", pwords)', 'string.Join("-", pints)', 'string.Join("-", pobjects)', 'string.Join(\'-\', "a", "b")', 'string.Join(\'-\', 1, 2)',
            'string.Join(",", vi, vd, vc, vm)', 'string.Join(", ", "a", vi, null)', 'string.Join(",", pints, pints)', 'string.Join(",", pwords, 1)',
            'string.Concat("a", "b", "c", "d", "e")', 'string.Concat(1, "a", 2.5, \'c\', 5)', 'string.Concat(pwords)', 'string.Concat(pobjects)', 'string.Concat("a", "b")', 'string.Concat(vi, vd)',
            'string.Format("{0}", vi)', 'string.Format("{0}{1}{2}", 1, 2, 3)', 'string.Format("{0}{1}{2}{3}", 1, 2, 3, 4)', 'string.Format("{0}{1}{2}{3}{4}", vi, vd, vc, vt, "s")',
            'string.Format("{0}{1}", pobjects)', 'string.Format("{0}{1}", pwords)', 'string.Format("{0}", pints)', 'string.Format("x")',
            'System.IO.Path.Combine("a", "b")', 'System.IO.Path.Combine("a", "b", "c", "d", "e")', 'System.IO.Path.Combine(pwords)',
            'string.IsNullOrEmpty(string.Concat())', 'System.HashCode.Combine(1, 2) == System.HashCode.Combine(1, 2)',
            # The same calls on a string the program holds (`pwords` is { "a", "b", "c" }) and
            # on one a call made: a span over its characters, not over a literal's.
            'pwords[0].Split(\',\').Length', 'pwords[1].Split(\',\', \';\')[0]', 'string.Join("-", pwords).Split(\'-\').Length', 'string.Join("-", pwords).Split(\'-\')[2]',
            'string.Join("-", pwords).Trim(\'a\', \'c\')', 'pwords[2].Trim(\'c\', \'x\')', 'pwords[2].TrimStart(\'x\', \'y\')', 'string.Join("-", pwords).TrimEnd(\'c\', \'-\')',
            '"a,b,,c".Split(\',\')[2]', '"a,b,,c".Split(\',\')[3]', '",a,".Split(\',\').Length', '"a b\\tc".Split().Length', '"a,b;c d.e".Split(\',\', \';\', \' \', \'.\').Length',
            'string.Join(",", pwords[0])', 'string.Join(",", vd)', 'string.Join(null, vi)']


def stack_set() -> list[str]:
    """`stackalloc` memory (IL `localloc`), over `corpus/Extensions/Stackalloc.cs`: what the
    interpreter models exactly, and the reads and pointers it must refuse instead of guess.
    Under `never`: the bodies are interpreted and nothing is called in the program."""
    s = "Stack."
    out = [f"{s}Sum({a})" for a in ["0", "1", "2", "4", "9", "vi", "vb"]]
    out += [f"{s}Walk({a})" for a in ["0", "3", "255", "256", "vi"]] + [f"{s}Narrow({a})" for a in ["0", "127", "128", "200", "70000", "-1", "vi", "vmax"]]
    out += [f"{s}Chars({a})" for a in ['""', '"ab"', '"abcdefghij"', "pwords[1]", '"\\u00e9\\u4e2d"']] + [f"{s}Longs({a})" for a in ["0", "vl", "long.MaxValue", "vi"]]
    out += [f"{s}{m}()" for m in ["Bytes", "Doubles", "Flags", "Filled", "Written", "Spanned"]]
    # Refused by name; the compiled program's answer for these is the stack's.
    out += [f"{s}{m}()" for m in ["Unwritten", "HalfWritten", "Outside", "Before", "Address", "Aligned", "Dangling", "Ordered", "Pair"]]
    out += [f"{s}Sum(2) + {s}Walk(1)", f"{s}Sum({s}Sum(2))"]
    return out


SETS = {"operators": operators, "rest": the_rest, "locals": locals_set, "calls": calls_set, "strings": strings_set, "params": params_set, "stack": stack_set}

HEAD = """using System;
using System.Globalization;
using Extensions;
static class P {
static string Name(System.Type t) {
    var u = System.Nullable.GetUnderlyingType(t);
    return u != null ? Name(u) + "?" : t.FullName;
}
static void R<T>(int i, System.Func<T> f) {
    try {
        object o = f();
        string v = o is null ? "null" : o is char ch ? ((int)ch).ToString() + " CHAR" : System.Convert.ToString(o, CultureInfo.InvariantCulture);
        System.Console.WriteLine(i + "\\t" + Name(typeof(T)) + "\\t" + v.Replace("\\t", " ").Replace("\\n", " "));
    } catch (System.Exception e) { System.Console.WriteLine(i + "\\tTHROW\\t" + e.GetType().FullName); }
}
static void Main() {
""" + LOCAL_DECLARATIONS + PARAMS_DECLARATIONS

CS_NAMES = {"System.Int32": "int", "System.UInt32": "uint", "System.Int64": "long", "System.UInt64": "ulong",
            "System.Single": "float", "System.Double": "double", "System.Decimal": "decimal", "System.Boolean": "bool",
            "System.Int16": "short", "System.UInt16": "ushort", "System.Byte": "byte", "System.SByte": "sbyte",
            "System.Char": "char", "System.String": "string"}


def compile_and_run(exprs: list[str], work: Path) -> tuple[dict[int, str], dict[int, tuple[str, str]]]:
    first = HEAD.count("\n") + 1
    (work / "p").mkdir(exist_ok=True)
    (work / "p" / "p.csproj").write_text(
        '<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><OutputType>Exe</OutputType><TargetFramework>net10.0</TargetFramework>'
        '<NoWarn>$(NoWarn);CS0162;CS0464;CS0458;CS0652;CS1718;CS8073;CS0675;CS1717;CS8520</NoWarn>'
        '<AllowUnsafeBlocks>true</AllowUnsafeBlocks></PropertyGroup>'
        # The `params` and `stack` sets' methods are the corpus's own files: both sides compile one text.
        f'<ItemGroup><Compile Include="../Program.cs"/><Compile Include="{ROOT / "difftest/corpus/Extensions/Params.cs"}"/>'
        f'<Compile Include="{ROOT / "difftest/corpus/Extensions/Stackalloc.cs"}"/></ItemGroup></Project>')
    errors: dict[int, str] = {}
    for _ in range(8):
        lines = ["" if i in errors else f"R({i}, () => {e});" for i, e in enumerate(exprs)]
        (work / "Program.cs").write_text(HEAD + "\n".join(lines) + "\n}}\n")
        built = subprocess.run(["dotnet", "build", str(work / "p"), "-nologo", "-v", "q", "-clp:NoSummary"], capture_output=True, text=True)
        found = re.findall(r"Program\.cs\((\d+),\d+\): error (CS\d+)", built.stdout)
        if not found:
            break
        for line, code in found:
            errors.setdefault(int(line) - first, code)
    ran = subprocess.run(["dotnet", "run", "--project", str(work / "p"), "--no-build"], capture_output=True, text=True, check=True)
    answers = {}
    for line in ran.stdout.splitlines():
        i, ty, value = line.split("\t", 2)
        answers[int(i)] = (ty, value)
    return errors, answers


# The func-eval mode each set is evaluated under: a CoreLib call reads statics and reaches JIT
# placeholders, which under `never` are refusals by design, not disagreements.
MODES = {"calls": "always", "strings": "always"}


def evaluate_in_hexdbg(exprs: list[str], work: Path, mode: str = "never") -> list[str]:
    (work / "in.txt").write_text("\n".join(exprs) + "\n")
    env = {"SWEEP_IN": str(work / "in.txt"), "SWEEP_OUT": str(work / "out.txt"), "SWEEP_MODE": mode}
    subprocess.run(["cargo", "test", "--release", "-p", "engine", "--test", "compiler_sweep", "--", "--ignored"],
                   cwd=ROOT / "hexdbg", env={**__import__("os").environ, **env}, check=True, capture_output=True)
    return (work / "out.txt").read_text().splitlines()


def code_of(message: str) -> str:
    m = message.split("is not evaluated: ")[-1]
    for needle, code in [("cannot be applied to operand of", "CS0023"), ("cannot be applied to operands", "CS0019"),
                         ("The call is ambiguous", "CS0121"), ("the call is ambiguous", "CS0121"), ("is ambiguous", "CS0034"), ("Cannot convert type", "CS0030"),
                         ("Type of conditional expression cannot be determined", "CS0173"), (": cannot convert from", "CS1503"),
                         ("The call is ambiguous between", "CS0121"), ("No overload for method", "CS1501"), ("Division by constant zero", "CS0020"),
                         ("cannot be inferred from the usage", "CS0411")]:
        if needle in m:
            return code
    return "other: " + m[:100]


def shape(value: str, ty: str):
    if ty.rstrip("?") == "string":
        return value[1:-1] if len(value) >= 2 and value[0] == value[-1] == '"' else value
    value = value.strip()
    if value == "null":
        return "null"
    if ty.rstrip("?") == "char":
        m = re.match(r"^(\d+)( CHAR| ')", value)
        return int(m.group(1)) if m else value
    value = value.strip('"')
    if value.lower() in ("true", "false"):
        return value.lower()
    value = {"∞": "inf", "-∞": "-inf", "NaN": "nan"}.get(value, value)
    if value in ("nan", "NaN"):
        return "NaN"
    try:
        return round(float(value), 5) if ty.rstrip("?") not in ("string",) else value
    except ValueError:
        return value


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--set", choices=sorted(SETS), action="append")
    ap.add_argument("--show", type=int, default=4)
    args = ap.parse_args()
    unexpected = refusals = expressions = 0
    for name in args.set or ["operators", "rest", "locals", "calls", "strings", "params", "stack"]:
        exprs = SETS[name]()
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            errors, answers = compile_and_run(exprs, work)
            ours = evaluate_in_hexdbg(exprs, work, MODES.get(name, "never"))
        classes: dict[tuple, list] = defaultdict(list)
        for i, text in enumerate(exprs):
            if i in errors:
                # A `?:` with no natural type gives the generic harness nothing to infer `T`
                # from: CS0411 here is the compiler's CS0173 (checked with `var`, 2026-11-02).
                code = "CS0173" if errors[i] == "CS0411" and text.startswith("true ?") else errors[i]
                want = ("ERR", code)
            elif i in answers:
                ty = answers[i][0]
                ty = CS_NAMES.get(ty.rstrip("?"), ty.rstrip("?")) + ("?" if ty.endswith("?") else "")
                want = ("THROW", answers[i][1]) if ty == "THROW" else ("OK", ty, shape(answers[i][1], ty))
            else:
                want = ("MISSING",)
            cols = ours[i].split("\t")
            # A throw is presented as a value typed `declared {thrown}` (EVALUATOR.md section 8
            # question 4), or refused naming the exception.
            thrown = re.search(r"\b(System\.\w+Exception)\b", cols[1]) if cols[0] in ("ERR", "OK") else None
            got = ("THROW", thrown.group(1)) if thrown and want[0] == "THROW" else ("ERR", code_of(cols[1])) if cols[0] == "ERR" else ("OK", cols[1], shape(cols[2], cols[1])) if cols[0] == "OK" else tuple(cols)
            if want == got:
                continue
            expected = (want[0] == "ERR" and want[1] in ("CS0220", "CS0221") and got[0] == "OK") or (
                # No applicable overload, worded two ways: Roslyn's CS7036 names a candidate it
                # chose to report (an extension of `MemoryExtensions`), hexdbg says CS1501.
                want == ("ERR", "CS7036") and got == ("ERR", "CS1501")) or (
                text.startswith("unchecked((") and "1e20" in text)
            # C# answers and hexdbg declines with a reason, not a compiler error: a gap the
            # evaluator says out loud, listed but not a disagreement about C#.
            refused = want[0] in ("OK", "THROW") and got[0] == "ERR" and got[1].startswith("other: ")
            key = ("expected" if expected else "refused" if refused else "DIFFERS", want[0] + (":" + want[1] if want[0] == "ERR" else ""),
                   got[0] + (":" + got[1] if got[0] == "ERR" else ""), "type" if want[0] == got[0] == "OK" and want[1] != got[1] else "")
            classes[key].append((text, want, got))
        total = sum(len(v) for v in classes.values())
        print(f"== {name}: {len(exprs)} expressions, {total} disagree")
        order = {"DIFFERS": 0, "refused": 1, "expected": 2}
        for key, rows in sorted(classes.items(), key=lambda kv: (order[kv[0][0]], -len(kv[1]))):
            print(f"  {len(rows):5d}  {' '.join(k for k in key if k)}")
            for text, want, got in rows[: args.show]:
                print(f"           {text}   C#: {want}   hexdbg: {got}")
            if key[0] == "DIFFERS":
                unexpected += len(rows)
            elif key[0] == "refused":
                refusals += len(rows)
        expressions += len(exprs)
    print(f"TOTAL: {expressions} expressions, {refusals} refused by hexdbg where C# answers")
    print("RESULT:", "no wrong answer: agrees with the compiler wherever it answers (expected classes and refusals aside)" if not unexpected else f"{unexpected} unexpected disagreement(s)")
    return 1 if unexpected else 0


if __name__ == "__main__":
    sys.exit(main())
