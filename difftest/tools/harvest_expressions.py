"""Collect every C# expression the suite asks, as the parser's corpus.

The parser's oracle is Roslyn, run offline (`hexdbg/EVALUATOR.md` §4), and an oracle needs
inputs. The suite already holds the best set there is: every `evaluate` expression, every
`set` target and value, and every breakpoint condition, across the hand-written scenarios
and the ones ported from netcoredbg's own DAP tests. They are real watch expressions rather
than invented ones, which is the point — netcoredbg's test authors wrote them to break an
evaluator.

    python tools/harvest_expressions.py            # write the corpus, report what changed
    python tools/harvest_expressions.py --stdout   # print it instead

Output is one expression per line, sorted, deduplicated, with `#` comments carrying the
counts. It lands in `hexdbg/crates/csharp-expr/tests/corpus/expressions.txt`, beside the
crate that consumes it, because a Rust test cannot reach into `difftest/` at build time.
"""

from __future__ import annotations

import argparse
import glob
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
DIFFTEST = os.path.dirname(HERE)
REPO = os.path.dirname(DIFFTEST)
CORPUS = os.path.join(REPO, "hexdbg", "crates", "csharp-expr", "tests", "corpus", "expressions.txt")


def scenario_files():
    return sorted(
        glob.glob(os.path.join(DIFFTEST, "scenarios", "*.json"))
        + glob.glob(os.path.join(DIFFTEST, "scenarios", "ported", "*.json"))
    )


def harvest():
    """expression -> the kinds of place it was found (evaluate, set, condition)."""
    found = {}

    def add(expr, kind):
        if not isinstance(expr, str):
            return
        expr = expr.strip()
        if not expr:
            return
        found.setdefault(expr, set()).add(kind)

    for path in scenario_files():
        with open(path, encoding="utf-8") as fh:
            doc = json.load(fh)
        for expr in doc.get("evaluate", []):
            add(expr, "evaluate")
        for bp in doc.get("breakpoints", []):
            for expr in bp.get("evaluate", []):
                add(expr, "evaluate")
            add(bp.get("condition"), "condition")
            for item in bp.get("set", []):
                # a `set` names either a variable in the tree or an expression; the value
                # is always an expression, and `1 = 1` is in the corpus on purpose
                add(item.get("expression"), "set")
                add(item.get("value"), "set")
            for change in bp.get("breakpoint_changes", []):
                for line in change.get("lines", []):
                    if isinstance(line, dict):
                        add(line.get("condition"), "condition")
        for fb in doc.get("function_breakpoints", []):
            add(fb.get("condition"), "condition")
    return found


def render(found):
    by_kind = {}
    for kinds in found.values():
        for kind in kinds:
            by_kind[kind] = by_kind.get(kind, 0) + 1
    lines = [
        "# Every C# expression the difftest suite asks, harvested by",
        "# difftest/tools/harvest_expressions.py. Do not edit by hand: re-run the tool.",
        "#",
        "# These are the parser's corpus, diffed against Roslyn by tools/roslyn-oracle.",
        "# They are real watch expressions from a debugger's own test suite, which is why",
        "# they are worth more than invented ones: netcoredbg's authors wrote them to break",
        "# an evaluator, and several of them do.",
        "#",
        "# %d expressions: %s"
        % (len(found), ", ".join("%s %d" % (k, v) for k, v in sorted(by_kind.items()))),
    ]
    lines.extend(sorted(found))
    return "\n".join(lines) + "\n"


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--stdout", action="store_true", help="print instead of writing the file")
    ap.add_argument("--out", default=CORPUS)
    args = ap.parse_args(argv)

    found = harvest()
    text = render(found)

    if args.stdout:
        sys.stdout.write(text)
        return 0

    os.makedirs(os.path.dirname(args.out), exist_ok=True)
    before = ""
    if os.path.exists(args.out):
        with open(args.out, encoding="utf-8") as fh:
            before = fh.read()
    with open(args.out, "w", encoding="utf-8", newline="\n") as fh:
        fh.write(text)

    if before == text:
        print("%s: unchanged, %d expressions" % (os.path.relpath(args.out, REPO), len(found)))
    else:
        old = len([l for l in before.splitlines() if l and not l.startswith("#")])
        print("%s: %d expressions (was %d)" % (os.path.relpath(args.out, REPO), len(found), old))
    return 0


if __name__ == "__main__":
    sys.exit(main())
