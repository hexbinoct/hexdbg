"""Negative controls for the differ and the normaliser.

A harness whose whole job is to notice wrong answers is worthless if it cannot itself be
shown to fail when it should. "Zero divergences" between two identical arms is not
evidence the comparison works — these tests are what make that green meaningful.

    python -m pytest tests -q        (or: python tests/test_diffing.py)
"""

from __future__ import annotations

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from difftest import diffing, normalize  # noqa: E402

# A trimmed but realistic capture, shaped exactly like what netcoredbg actually returns.
CAPTURE = {
    "scenario": "basics",
    "stops": [
        {
            "reason": "breakpoint",
            "frames": [{"name": "Basics.Program.Probe()", "line": 48, "source": "Program.cs"}],
            "scopes": [
                {
                    "name": "Locals",
                    "variables": [
                        {"name": "text", "value": '"hello"', "type": "string"},
                        {
                            "name": "numbers",
                            "value": "{int[5]}",
                            "type": "int[]",
                            "children": [{"name": "[0]", "value": "3", "type": "int"}],
                        },
                    ],
                }
            ],
            "evaluate": {"ratio": {"success": True, "result": "1.5", "type": "double"}},
        }
    ],
}


def clone(mutate):
    import copy

    data = copy.deepcopy(CAPTURE)
    mutate(data)
    return data


def check(name, condition):
    print(f"  {'PASS' if condition else 'FAIL'}  {name}")
    return condition


def main() -> int:
    ok = True

    # --- the differ must be silent on identical input, or every other test is meaningless
    ok &= check("identical captures produce no divergence", diffing.diff(CAPTURE, CAPTURE) == [])

    # --- a wrong value is the whole point of the harness
    wrong = clone(lambda d: d["stops"][0]["scopes"][0]["variables"][0].__setitem__("value", '"HELLO"'))
    found = diffing.diff(CAPTURE, wrong)
    ok &= check("a changed variable value is caught", len(found) == 1)
    ok &= check(
        "and the path points at it",
        found and found[0]["path"] == ".stops[0].scopes[0].variables[0].value",
    )

    # --- a value that is silently absent is just as wrong as one that is different
    dropped = clone(lambda d: d["stops"][0]["scopes"][0]["variables"].pop(1))
    found = diffing.diff(CAPTURE, dropped)
    ok &= check("a dropped variable is caught", any(f["kind"] == "length" for f in found))

    # --- nested expansion must be compared, not just the top level
    nested = clone(
        lambda d: d["stops"][0]["scopes"][0]["variables"][1]["children"][0].__setitem__("value", "99")
    )
    ok &= check("a wrong nested child value is caught", len(diffing.diff(CAPTURE, nested)) == 1)

    # --- evaluate results are part of the contract
    evaluated = clone(lambda d: d["stops"][0]["evaluate"]["ratio"].__setitem__("result", "2.5"))
    ok &= check("a wrong evaluate result is caught", len(diffing.diff(CAPTURE, evaluated)) == 1)

    # --- a stop that never happened
    extra = clone(lambda d: d["stops"].append(d["stops"][0]))
    ok &= check("a differing stop count is caught", any(f["kind"] == "length"
                                                        for f in diffing.diff(CAPTURE, extra)))

    # --- normalisation must remove volatile handles ...
    volatile = {"variablesReference": 1234, "name": "x", "value": "1"}
    cleaned = normalize.normalize(volatile)
    ok &= check("variablesReference is normalised away", "variablesReference" not in cleaned)
    ok &= check("but the value survives", cleaned.get("value") == "1")

    # --- ... without erasing a real difference in the same object
    a = normalize.normalize({"variablesReference": 1, "value": "1"})
    b = normalize.normalize({"variablesReference": 2, "value": "2"})
    ok &= check("differing handles alone do not diverge",
                diffing.diff(normalize.normalize({"variablesReference": 1, "value": "1"}),
                             normalize.normalize({"variablesReference": 9, "value": "1"})) == [])
    ok &= check("but a real difference behind them still does", diffing.diff(a, b) != [])

    # --- addresses inside rendered values are volatile; the rest of the string is not
    ok &= check(
        "addresses are normalised",
        normalize.normalize("{Node} @ 0x00007FFE1234") == normalize.normalize("{Node} @ 0x00001111"),
    )
    ok &= check(
        "type names are not",
        normalize.normalize("{Node}") != normalize.normalize("{Other}"),
    )

    # --- adjudication identity
    d1 = {"path": ".a", "kind": "value", "left": "1", "right": "2"}
    d2 = {"path": ".a", "kind": "value", "left": "1", "right": "3"}
    ok &= check("same divergence has a stable fingerprint",
                diffing.fingerprint(d1, "p") == diffing.fingerprint(d1, "p"))
    ok &= check("a changed value invalidates the old judgement",
                diffing.fingerprint(d1, "p") != diffing.fingerprint(d2, "p"))
    ok &= check("the same difference under a different pair is a different item",
                diffing.fingerprint(d1, "p") != diffing.fingerprint(d1, "q"))

    # --- triage routes judged vs untriaged
    class Store:
        def verdict(self, key):
            return {"verdict": "expected", "note": "known"} if key == diffing.fingerprint(d1, "p") else None

    result = diffing.triage([d1, d2], "p", Store())
    ok &= check("a judged divergence is not untriaged", len(result["judged"]) == 1)
    ok &= check("an unjudged one is", len(result["untriaged"]) == 1)

    print("\nRESULT:", "all negative controls pass" if ok else "SOME CONTROLS FAILED")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
