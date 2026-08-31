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

from difftest import capture, dapclient, diffing, normalize  # noqa: E402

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


# --- a scripted DAP peer, so the stop loop can be driven without a debugger ---------

FRAME = {"id": 1, "name": "Ns.Program.Main()", "line": 10, "column": 5,
         "source": {"name": "Program.cs"}}


class _FakeClient:
    """Answers exactly the requests run_scenario makes, from a script of stop stacks."""

    def __init__(self, stacks):
        self._stacks = list(stacks)
        self._pending = []

    def request(self, command, arguments=None, timeout=30, required=True):
        if command == "setBreakpoints":
            return {"body": {"breakpoints": [{"verified": True, "line": 10}]}}
        if command == "stackTrace":
            return {"body": {"stackFrames": self._pending}}
        return {"body": {"scopes": []}}

    def request_async(self, command, arguments=None):
        return object()

    def await_response(self, q, command, timeout=30):
        return {"body": {}}

    def wait_event(self, name, timeout=30):
        if name == "stopped":
            if not self._stacks:
                raise dapclient.DapTimeout("the script ran out of stops")
            self._pending = self._stacks.pop(0)
            return {"body": {"threadId": 1, "reason": "breakpoint"}}
        return {"body": {}}

    def body(self, response):
        return response.get("body", {})

    def close(self):
        pass


class _FakeAdapter:
    name = "fake"

    def argv(self):
        return []

    def initialize_args(self):
        return {}

    def launch_args(self, program, cwd, scenario):
        return {}


def _run_fake_scenario(stacks):
    """Drive run_scenario over a scripted sequence of stop stacks; [] means no stack."""
    scenario = {"name": "fake", "source": "Program.cs",
                "breakpoints": [{"line": 10, "marker": "BREAK1"}],
                "stops": sum(1 for stack in stacks if stack)}
    real = capture.DapClient
    capture.DapClient = lambda argv, cwd=None, log=None: _FakeClient(stacks)
    try:
        return capture.run_scenario(_FakeAdapter(), scenario, "prog.dll", ".")
    finally:
        capture.DapClient = real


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
        "and the path names what differed",
        found and found[0]["path"] == ".stops[0].scopes[0:Locals].variables[0:text].value",
    )

    # --- a value that is silently absent is just as wrong as one that is different
    dropped = clone(lambda d: d["stops"][0]["scopes"][0]["variables"].pop(1))
    found = diffing.diff(CAPTURE, dropped)
    ok &= check("a dropped variable is caught", any(f["kind"] == "members" for f in found))
    ok &= check("and it says which member went missing",
                any("numbers" in f["left"] for f in found if f["kind"] == "members"))

    # --- structural difference must be reported once, not cascade into invented pairings.
    #     netcoredbg expands a List<string> into its private fields; sharpdbg shows a
    #     collection view. Descending positionally through that pairs `_size` with `[1]`
    #     and reports `2` vs `"beta"` as a value disagreement between unrelated nodes.
    raw_fields = {"name": "names", "value": "{List<string>}", "children": [
        {"name": "_items", "value": "{string[4]}"},
        {"name": "_size", "value": "2"},
        {"name": "_version", "value": "2"},
    ]}
    view = {"name": "names", "value": "Count = 2", "children": [
        {"name": "[0]", "value": '"alpha"'},
        {"name": "[1]", "value": '"beta"'},
        {"name": "Raw View", "value": ""},
    ]}
    found = diffing.diff({"variables": [raw_fields]}, {"variables": [view]})
    structural = [f for f in found if f["kind"] == "members"]
    ok &= check("a different member set is one divergence, not one per child",
                len(structural) == 1)
    ok &= check("and nothing descends into the invented pairings",
                not any(f["path"].endswith("[1:_size].value") for f in found))
    ok &= check("the value difference on the node itself is still reported",
                any(f["path"].endswith("[0:names].value") for f in found))

    # --- but a member that *does* line up must still have its value compared, or the
    #     structural report would become a place for real bugs to hide.
    left = {"variables": [{"name": "a", "value": "1"}, {"name": "b", "value": "2"},
                          {"name": "c", "value": "3"}]}
    right = {"variables": [{"name": "a", "value": "1"}, {"name": "x", "value": "9"},
                           {"name": "c", "value": "WRONG"}]}
    found = diffing.diff(left, right)
    ok &= check("a wrong value on an aligned member survives a structural difference",
                any(f["path"] == ".variables[2:c].value" for f in found))

    # --- ordering is part of what a debugger gets right, so a pure reordering must not be
    #     silently absorbed by aligning on name
    shuffled = {"variables": [{"name": "b", "value": "2"}, {"name": "a", "value": "1"},
                              {"name": "c", "value": "3"}]}
    found = diffing.diff(left, shuffled)
    ok &= check("a reordering is caught", any(f["kind"] == "order" for f in found))
    ok &= check("and is reported as order, not as changed values",
                all(f["kind"] == "order" for f in found))

    # --- frames are NOT name-keyed: a frame's `name` is a rendered display string, and
    #     two correct debuggers format it differently ("Basics.dll!" prefixes, parameter
    #     lists). Aligning on it would stop the rest of the frame being compared at all.
    frames_left = {"frames": [{"name": "P.Probe()", "line": 48}]}
    frames_right = {"frames": [{"name": "P.dll!P.Probe(int[] n)", "line": 99}]}
    found = diffing.diff(frames_left, frames_right)
    ok &= check("a wrong frame line is caught even when the frame name is formatted differently",
                any(f["path"] == ".frames[0:P.Probe()].line" for f in found))

    # --- per-breakpoint expression routing (ported netcoredbg tests). The silent failure
    #     here is the dangerous one: if a stop's line matches no declared breakpoint the
    #     scenario evaluates NOTHING, both arms agree about nothing, and the run is green
    #     for exactly the wrong reason.
    scenario = {
        "evaluate": ["everywhere"],
        "breakpoints": [
            {"marker": "BREAK1", "line": 10, "evaluate": ["only_at_1"]},
            {"marker": "BREAK2", "line": 20, "evaluate": ["only_at_2"]},
        ],
    }
    ok &= check("a stop asks its own breakpoint's expressions",
                capture._expressions_for(scenario, 20) == ["everywhere", "only_at_2"])
    ok &= check("and not another breakpoint's",
                "only_at_1" not in capture._expressions_for(scenario, 20))
    ok &= check("a scenario-wide list is asked at every stop",
                capture._expressions_for(scenario, 10)[0] == "everywhere")
    ok &= check("an unmatched line still asks the scenario-wide list, never nothing",
                capture._expressions_for(scenario, 999) == ["everywhere"])
    ok &= check("the stop records which breakpoint it landed on",
                capture._marker_at(scenario, 20) == "BREAK2"
                and capture._marker_at(scenario, 999) is None)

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
        def __init__(self, rules=()):
            self.rules = list(rules)

        def verdict(self, key):
            return {"verdict": "expected", "note": "known"} if key == diffing.fingerprint(d1, "p") else None

        def rule_for(self, path, pair=""):
            for rule in self.rules:
                if not diffing.path_matches(path, rule["pattern"]):
                    continue
                if "pair" in rule and not diffing.path_matches(pair, rule["pair"]):
                    continue
                return rule
            return None

    result = diffing.triage([d1, d2], "p", Store())
    ok &= check("a judged divergence is not untriaged", len(result["judged"]) == 1)
    ok &= check("an unjudged one is", len(result["untriaged"]) == 1)

    # --- path rules cover divergences whose values are inherently unstable, which a
    #     value-keyed fingerprint never could
    unstable = [
        {"path": ".a.handle", "kind": "value", "left": "227171032", "right": "-430170688"},
        {"path": ".a.handle", "kind": "value", "left": "999", "right": "111"},
    ]
    rule = [{"pattern": "*.handle", "verdict": "expected", "note": "native handle"}]
    covered = diffing.triage(unstable, "p", Store(rule))
    ok &= check("a path rule covers both, despite different values",
                len(covered["judged"]) == 2 and not covered["untriaged"])
    ok &= check("and does not cover a different path",
                len(diffing.triage([{"path": ".a.value", "kind": "value", "left": "1",
                                     "right": "2"}], "p", Store(rule))["untriaged"]) == 1)

    # --- the bracket trap. Real paths are full of brackets, and fnmatch reads `[...]` as a
    #     character class, so a rule can match nothing while looking perfectly correct.
    #     A rule that matches nothing is indistinguishable from a rule that is not needed,
    #     which is the worst failure an adjudication file can have.
    real_path = ".stops[0].scopes[0:Locals].variables[1:person].children[0:EqualityContract].value"
    ok &= check("a bracketed pattern matches a bracketed path",
                diffing.path_matches(real_path, "*.children[*:EqualityContract]*"))
    ok &= check("brackets are literal, not a character class",
                not diffing.path_matches(".stops[0].variables[1:E].value",
                                         "*.children[*:EqualityContract]*"))
    ok &= check("a pattern must match the whole path",
                not diffing.path_matches(".a.b", "*.children[*:X]*"))

    # --- a rule scoped to one arm pairing must not suppress the same path elsewhere.
    #     "sharpdbg never populates namedVariables" is a fact about one implementation;
    #     a path-only rule for it would also hide a real netcoredbg-vs-netcoredbg
    #     divergence on that same field. Entries are already keyed on the pair, so rules
    #     being pair-blind was an asymmetry a broad rule could hide behind.
    scoped = [{"pattern": "*.namedVariables", "pair": "* vs sharpdbg/*",
               "verdict": "gap", "note": "sharpdbg omits the DAP paging hint"}]
    hit = {"path": ".a.namedVariables", "kind": "value", "left": "3", "right": "<absent>"}
    ok &= check("a pair-scoped rule covers its own pairing",
                len(diffing.triage([hit], "netcoredbg/net10.0 vs sharpdbg/net10.0",
                                   Store(scoped))["judged"]) == 1)
    ok &= check("and leaves the same path untriaged under a different pairing",
                len(diffing.triage([hit], "netcoredbg/net10.0 vs netcoredbg/net9.0",
                                   Store(scoped))["untriaged"]) == 1)
    ok &= check("a rule with no pair pattern still applies to every pairing",
                len(diffing.triage([hit], "netcoredbg/net10.0 vs netcoredbg/net9.0",
                                   Store([{"pattern": "*.namedVariables",
                                           "verdict": "expected",
                                           "note": "any"}]))["judged"]) == 1)

    # --- a `stopped` event with no stack must not become a stop.
    #     sharpdbg intermittently announces one during nc-evaluate. Counted as a stop it
    #     shifts every later stop by one, and because `stops` are diffed positionally a
    #     single stray event then diverges at nearly every path below it - ~900 bogus
    #     divergences from one cause, which is the cascade this harness already had to be
    #     taught to avoid one level down. It must be skipped, counted, and not swallowed.
    stray = _run_fake_scenario([[FRAME], [], [FRAME]])
    ok &= check("a stopped event with no stack is not captured as a stop",
                len(stray.data["stops"]) == 2)
    ok &= check("and the stops after it are not shifted",
                [s["marker"] for s in stray.data["stops"]] == ["BREAK1", "BREAK1"])
    ok &= check("and it is recorded rather than swallowed",
                stray.data["stops_without_stack"] == 1)
    clean = _run_fake_scenario([[FRAME], [FRAME]])
    ok &= check("a clean run records none",
                clean.data["stops_without_stack"] == 0 and len(clean.data["stops"]) == 2)

    print("\nRESULT:", "all negative controls pass" if ok else "SOME CONTROLS FAILED")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
