"""Negative controls for the differ and the normaliser.

A harness whose whole job is to notice wrong answers is worthless if it cannot itself be
shown to fail when it should. "Zero divergences" between two identical arms is not
evidence the comparison works — these tests are what make that green meaningful.

    python -m pytest tests -q        (or: python tests/test_diffing.py)
"""

from __future__ import annotations

import pathlib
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

    def __init__(self, stacks, ends=False, dies_on=None, outputs=None):
        self._stacks = list(stacks)
        # `output` events the adapter wrote over the run, handed out once when taken.
        self._outputs = list(outputs or [])
        self._pending = []
        # `dies_on=(command, value)`: the adapter process exits on that request, the way
        # sharpdbg does on setVariable, and answers nothing ever again.
        self._dies_on = dies_on
        self._dead = False
        # A tiny variables tree with state, so a set script can be seen to take effect:
        # Locals (ref 100) holds `total` and `chain`; `chain` (ref 101) holds `Name`.
        self._vars = {"total": "1", "Name": '"n"'}
        # With `ends`, running out of scripted stops means the program ended -- the
        # adapter says `terminated` -- rather than the adapter falling silent.
        self._ends = ends
        # Every request in order, so a control can ask *when* something was sent, not
        # only what came back.
        self.requests = []
        # The scripted stop being served: a list of frames, or a dict with `reason`,
        # `frames` and optionally `exceptionInfo` for a stop that is not a breakpoint.
        self._current = {}

    def request(self, command, arguments=None, timeout=30, required=True):
        arguments = arguments or {}
        self.requests.append((command, arguments))
        if command == "setExceptionBreakpoints":
            return {"success": True, "body": {"breakpoints": [
                {"verified": True} for _ in arguments.get("filters", [])]}}
        if command == "setFunctionBreakpoints":
            # One answer per name, in order; a name the fake "cannot find" is refused
            # with a message, the way both oracles answer an unknown function.
            return {"success": True, "body": {"breakpoints": [
                {"verified": False, "message": f"no function {bp['name']!r}"}
                if bp["name"].startswith("missing") else {"verified": True, "line": 20}
                for bp in arguments.get("breakpoints", [])]}}
        if command == "threads":
            # The stopping thread (id 1) and a named worker; a stop scripted with
            # `threads: []` is an adapter whose list is empty.
            if self._current.get("threads") == []:
                return {"success": True, "body": {"threads": []}}
            return {"success": True, "body": {"threads": [
                {"id": 1, "name": "Main Thread"}, {"id": 7, "name": "worker-named"}]}}
        if command == "exceptionInfo":
            info = self._current.get("exceptionInfo")
            if info is None:
                return {"success": False, "message": "no exception on this thread"}
            return {"success": True, "body": info}
        if self._dead:
            raise dapclient.DapExited(f"adapter exited before {command} could be sent")
        if self._dies_on and (command, arguments.get("value", arguments.get("expression"))) \
                == tuple(self._dies_on):
            self._dead = True
            raise dapclient.DapExited(f"adapter exited before responding to {command}")
        if command == "setBreakpoints":
            # One answer per requested line, echoing it, so a re-send mid-run is
            # answered for the set it asked about.
            return {"success": True, "body": {"breakpoints": [
                {"verified": True, "line": bp["line"]} for bp in arguments.get("breakpoints", [])]}}
        if command == "stackTrace":
            return {"body": {"stackFrames": self._pending}}
        if command == "scopes":
            return {"body": {"scopes": [{"name": "Locals", "variablesReference": 100}]}}
        if command == "variables":
            if arguments.get("variablesReference") == 100:
                return {"body": {"variables": [
                    {"name": "total", "value": self._vars["total"], "type": "int",
                     "variablesReference": 0},
                    {"name": "chain", "value": "{Chain}", "type": "Chain",
                     "variablesReference": 101}]}}
            if arguments.get("variablesReference") == 101:
                return {"body": {"variables": [
                    {"name": "Name", "value": self._vars["Name"], "type": "string",
                     "variablesReference": 0}]}}
            return {"body": {"variables": []}}
        if command == "setVariable":
            if arguments.get("value") == "bad":
                return {"success": False, "message": "cannot convert 'bad'"}
            self._vars[arguments["name"]] = arguments["value"]
            return {"success": True, "body": {"value": arguments["value"], "type": "int"}}
        if command == "setExpression":
            self._vars[arguments["expression"]] = arguments["value"]
            return {"success": True, "body": {"value": arguments["value"]}}
        if command == "evaluate":
            # A stop scripted with `values` answers from them, so a value that exists at
            # one landing and not at the next can be scripted; a name it does not list is
            # refused there, the way a debugger refuses an unknown name.
            values = self._current.get("values")
            if values is not None:
                expression = arguments.get("expression")
                if expression not in values:
                    return {"success": False, "message": f"no {expression!r} here"}
                body = {"result": values[expression], "type": "int"}
                # A stop scripted with `hints` answers those expressions with that
                # `presentationHint`, the way an adapter marks a throw or an offer.
                hint = (self._current.get("hints") or {}).get(expression)
                if hint is not None:
                    body["presentationHint"] = hint
                return {"success": True, "body": body}
            return {"success": True,
                    "body": {"result": self._vars.get(arguments.get("expression"), "?")}}
        return {"body": {"scopes": []}}

    def request_async(self, command, arguments=None):
        self.requests.append((command, arguments or {}))
        return object()

    def await_response(self, q, command, timeout=30):
        return {"success": True, "body": {}}

    def wait_event(self, name, timeout=30):
        if self._dead:
            raise dapclient.DapExited(f"adapter exited before event {name!r}")
        names = (name,) if isinstance(name, str) else tuple(name)
        if "stopped" in names:
            if not self._stacks:
                if self._ends and "terminated" in names:
                    return {"event": "terminated", "body": {}}
                raise dapclient.DapTimeout("the script ran out of stops")
            entry = self._stacks.pop(0)
            self._current = entry if isinstance(entry, dict) else {"frames": entry}
            self._pending = self._current.get("frames", [])
            body = {"threadId": 1, "reason": self._current.get("reason", "breakpoint")}
            if "text" in self._current:
                body["text"] = self._current["text"]
            return {"event": "stopped", "body": body}
        return {"event": names[0], "body": {}}

    def take_events(self, name):
        # A stop scripted with `breakpoint_events` had those arrive before it. Nothing is
        # ever early: the scripted stops arrive only when waited for.
        if name == "output":
            taken, self._outputs = self._outputs, []
            return [{"event": "output", "body": body} for body in taken]
        if name != "breakpoint":
            return []
        events = self._current.get("breakpoint_events", [])
        self._current = dict(self._current, breakpoint_events=[])
        return [{"event": "breakpoint", "body": {"reason": "changed", "breakpoint": bp}} for bp in events]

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

    def attach_args(self, pid, scenario):
        return {"processId": pid}


def frame_at(line):
    return dict(FRAME, line=line)


MARKERS = {"BREAK1": 10, "INSIDE": 20, "AFTER": 30}


LAST_CLIENT = None


def _run_fake_scenario(stacks, steps=None, also_break_at=None, ends=False, stops=None,
                       sets=None, dies_on=None, filters_at=None, initial_filters=None,
                       function_sets=None, threads=False, condition=None, changes=None,
                       while_running=None, attach=False, path=None, fields=None, outputs=None,
                       scenario_fields=None):
    """Drive run_scenario over a scripted sequence of stop stacks; [] means no stack.

    `ends` makes the fake adapter report the program over once the script is exhausted;
    `stops` overrides how many stops the scenario expects, to owe it more than it gets;
    `sets` is a set script for the first breakpoint; `filters_at` is that breakpoint's
    `exception_breakpoints` list and `initial_filters` the scenario-wide set;
    `function_sets` is the scenario's `function_breakpoints` script. The fake client is
    left in LAST_CLIENT so a control can read the requests it received. `fields` is
    merged into the first breakpoint (`hitCondition`, `logMessage`); `outputs` are the
    `output` event bodies the fake adapter writes over the run; `scenario_fields` is
    merged into the scenario itself (`landing_evaluate`, `entry_steps`)."""
    global LAST_CLIENT
    breakpoint = {"line": 10, "marker": "BREAK1"}
    if condition is not None:
        breakpoint["condition"] = condition
    if path is not None:
        breakpoint["path"] = path
    breakpoint.update(fields or {})
    if steps:
        breakpoint["steps"] = steps
    if sets:
        breakpoint["set"] = sets
    if filters_at:
        breakpoint["exception_breakpoints"] = filters_at
    breakpoints = [breakpoint]
    for line, marker in (also_break_at or {}).items():
        breakpoints.append({"line": line, "marker": marker})
    if stops is None:
        stops = len(breakpoints) if steps else sum(1 for stack in stacks if stack)
    scenario = {"name": "fake", "source": "Program.cs", "markers": MARKERS,
                "breakpoints": breakpoints, "stops": stops}
    if initial_filters is not None:
        scenario["exception_breakpoints"] = initial_filters
    if function_sets is not None:
        scenario["function_breakpoints"] = function_sets
    if threads:
        scenario["threads"] = True
    if changes is not None:
        scenario["breakpoint_changes"] = changes
    if while_running is not None:
        scenario["while_running"] = while_running
    if attach:
        scenario["attach"] = True
    scenario.update(scenario_fields or {})
    real = capture.DapClient
    real_spawn = capture.spawn_debuggee
    spawned = []

    class _FakeProcess:
        pid = 4242

        def poll(self):
            return 0

    def spawn(program, cwd, args):
        spawned.append((program, cwd, args))
        return _FakeProcess()

    capture.spawn_debuggee = spawn

    def make(argv, cwd=None, log=None):
        global LAST_CLIENT
        LAST_CLIENT = _FakeClient(stacks, ends=ends, dies_on=dies_on, outputs=outputs)
        return LAST_CLIENT

    capture.DapClient = make
    try:
        result = capture.run_scenario(_FakeAdapter(), scenario, "prog.dll", ".")
        result.spawned = spawned
        return result
    finally:
        capture.DapClient = real
        capture.spawn_debuggee = real_spawn


def clone(mutate):
    import copy

    data = copy.deepcopy(CAPTURE)
    mutate(data)
    return data


def check(name, condition):
    print(f"  {'PASS' if condition else 'FAIL'}  {name}")
    return condition


def _corpus_build_lock_controls() -> bool:
    """A corpus build holds the lock the live tests' builds take (2026-10-31).

    Unlocked, a difftest build beside `cargo test` writes a project's `obj/` and `bin/`
    together with the tests' build of it. The failure is silent until it races: the
    controls are that `build` holds the lock while `dotnet build` runs, that the lock
    excludes a second holder (another open of the file, as another process's would be), and
    that it is the tests' file (`hexdbg/crates/engine/tests/common/build.rs`).
    """
    import os
    import subprocess
    import tempfile
    import types

    from difftest import run

    def held_elsewhere(path) -> bool:
        """Whether a fresh open of `path` is refused the lock right now."""
        fd = os.open(path, os.O_RDWR | os.O_CREAT, 0o644)
        try:
            if os.name == "nt":
                import msvcrt
                try:
                    msvcrt.locking(fd, msvcrt.LK_NBLCK, 1)
                except OSError:
                    return True
                os.lseek(fd, 0, os.SEEK_SET)
                msvcrt.locking(fd, msvcrt.LK_UNLCK, 1)
                return False
            import fcntl
            try:
                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except OSError:
                return True
            fcntl.flock(fd, fcntl.LOCK_UN)
            return False
        finally:
            os.close(fd)

    ok = check("the corpus build lock is the live tests' file",
               run.CORPUS_BUILD_LOCK == Path(__file__).resolve().parent.parent / "corpus" / ".build.lock")
    box = Path(tempfile.mkdtemp(prefix="difftest-lock-"))
    real_lock, real_run = run.CORPUS_BUILD_LOCK, run.subprocess.run
    run.CORPUS_BUILD_LOCK = box / ".build.lock"
    try:
        with run.corpus_build_lock():
            ok &= check("while one holds the corpus build lock, another open of it is refused",
                        held_elsewhere(run.CORPUS_BUILD_LOCK))
        ok &= check("and once it is let go, it is free", not held_elsewhere(run.CORPUS_BUILD_LOCK))

        project = box / "Fake"
        (project / "bin" / "Debug" / "net10.0").mkdir(parents=True)
        (project / "bin" / "Debug" / "net10.0" / "Fake.dll").write_bytes(b"")
        seen = []

        def fake_run(argv, **kwargs):
            seen.append((argv[:2], held_elsewhere(run.CORPUS_BUILD_LOCK)))
            return subprocess.CompletedProcess(argv, 0, "", "")

        run.subprocess = types.SimpleNamespace(run=fake_run)
        run.build(project, "net10.0")
        ok &= check("a corpus build runs `dotnet build` under the lock",
                    seen == [(["dotnet", "build"], True)])
        ok &= check("and lets it go after", not held_elsewhere(run.CORPUS_BUILD_LOCK))
    finally:
        run.CORPUS_BUILD_LOCK = real_lock
        run.subprocess = subprocess
        assert run.subprocess.run is real_run
        import shutil
        shutil.rmtree(box, ignore_errors=True)
    return ok


def _func_eval_arm_controls() -> bool:
    """hexdbg in `funcEval: always` as an arm of its own (2026-10-19).

    The failure modes are all silent ones: the always arm written to the default arm's
    dump file or judged under its pairing (a note about `onRequest` covering an `always`
    answer, or the reverse); an archive without the arm compared as if it had nothing to
    say. Each control below is one of those.
    """
    import contextlib
    import io
    import json
    import shutil
    import tempfile
    import types

    from difftest import adapters, crossdiff, run, stale

    ok = True
    hexdbg = {"adapter": "hexdbg", "framework": "net10.0"}
    always = dict(hexdbg, func_eval="always")
    base = {"adapter": "netcoredbg", "framework": "net10.0"}
    scenario = {"name": "probe", "arms": [base, hexdbg, always]}
    default_pair = "netcoredbg/net10.0 vs hexdbg/net10.0"
    always_pair = "netcoredbg/net10.0 vs hexdbg-always/net10.0"

    # --- the name carries the mode, and only when it is not the default
    ok &= check("the default hexdbg arm keeps the name every judgement is recorded under",
                adapters.arm_name(hexdbg) == "hexdbg/net10.0"
                and adapters.arm_name(dict(hexdbg, func_eval="onRequest")) == "hexdbg/net10.0")
    ok &= check("an arm in always is named for its mode",
                adapters.arm_name(always) == "hexdbg-always/net10.0")
    ok &= check("and so is one the scenario moved to another mode, not only the arm",
                adapters.arm_name(hexdbg, {"func_eval": "never"}) == "hexdbg-never/net10.0")
    ok &= check("an arm's own mode wins over the scenario's in its name, as in its launch",
                adapters.arm_name(dict(hexdbg, func_eval="onRequest"), {"func_eval": "always"})
                == "hexdbg/net10.0")
    ok &= check("an oracle's name never changes for a func_eval knob it does not read",
                adapters.arm_name(dict(base, func_eval="always")) == "netcoredbg/net10.0")
    launch = adapters.HexDbg.launch_args.__get__(object.__new__(adapters.HexDbg))
    ok &= check("the arm's mode reaches the launch request; the default arm still sends onRequest",
                launch("p.dll", ".", dict(scenario, _arm=always))["funcEval"] == "always"
                and launch("p.dll", ".", dict(scenario, _arm=hexdbg))["funcEval"] == "onRequest")

    try:
        run.arm_names({"name": "x", "arms": [base, hexdbg, dict(hexdbg, func_eval="onRequest")]})
        refused = False
    except RuntimeError:
        refused = True
    ok &= check("two arms under one name are refused, not merged into one dump and one pairing",
                refused)
    ok &= check("and a well-formed scenario names its arms in order",
                run.arm_names(scenario) == ["netcoredbg/net10.0", "hexdbg/net10.0",
                                            "hexdbg-always/net10.0"])
    ok &= check("a rule scoped to the default arm's pairing does not reach the always arm's",
                diffing.path_matches(default_pair, "* vs hexdbg/net10.0")
                and not diffing.path_matches(always_pair, "* vs hexdbg/net10.0")
                and not diffing.path_matches(always_pair, default_pair))

    # --- end to end through run.diff_and_triage: each pairing is judged by its own entries
    box = Path(tempfile.mkdtemp())
    scenario_path = box / "probe.json"
    scenario_path.write_text(json.dumps(scenario))
    capture_of = lambda value, other="same": {"stops": [{"marker": "m", "value": value,
                                                         "other": other}]}
    args = types.SimpleNamespace(accept=None, accept_only=None, accept_left=None,
                                 accept_right=None, accept_pair=None, verdict="expected",
                                 as_rule=False, baseline=None, adjudications=None, stale=False)
    worse = diffing.diff(capture_of("1"), capture_of("2"))[0]

    def store_with(*pairs_verdicts):
        path = box / "adjudications" / "probe.json"
        if path.exists():
            path.unlink()
        store = diffing.Adjudications(path)
        for pair, verdict in pairs_verdicts:
            store.record(diffing.fingerprint(worse, pair), worse, pair, verdict, "a note")
        store.save()

    def triage(normalised):
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            code = run.diff_and_triage(args, scenario_path, scenario, normalised)
        return code, buf.getvalue()
    same = [("netcoredbg/net10.0", capture_of("1")), ("hexdbg/net10.0", capture_of("2")),
            ("hexdbg-always/net10.0", capture_of("2"))]
    for verdict in ("gap", "expected", "flaky"):
        store_with((default_pair, verdict))
        code, out = triage(same)
        ok &= check(f"a row the always arm answers word for word as the default arm, judged "
                    f"{verdict} there, is untriaged under the always arm's own pairing",
                    code == 1 and f"===== {always_pair} =====\ndivergences: 1  judged: 0" in out
                    and f"===== {default_pair} =====\ndivergences: 1  judged: 1" in out)
    store_with((always_pair, "expected"))
    code, out = triage(same)
    ok &= check("and the reverse: an always-arm entry does not cover the default arm",
                code == 1 and f"===== {default_pair} =====\ndivergences: 1  judged: 0" in out)
    store_with((default_pair, "gap"), (always_pair, "gap"))
    code, out = triage(same)
    ok &= check("with an entry under each pairing the run is green", code == 0)
    code, out = triage([("netcoredbg/net10.0", capture_of("1")),
                        ("hexdbg/net10.0", capture_of("2")),
                        ("hexdbg-always/net10.0", capture_of("1", "moved"))])
    ok &= check("a row only the always arm has is its own, untriaged under its own pairing",
                code == 1 and "UNTRIAGED .stops[0].other" in out)

    # --- a dump: the file is named for the arm, the mode is recorded, and an archive
    #     without the arm is a named absence, not a crash and not a silent skip
    dump = box / "dump"
    with contextlib.redirect_stdout(io.StringIO()):
        run.dump_captures(same, dump, "probe",
                          {"hexdbg/net10.0": "onRequest", "hexdbg-always/net10.0": "always"})
    meta = json.loads((dump / "probe" / "_meta.json").read_text())
    ok &= check("a dump writes the always arm to its own file and records its mode",
                (dump / "probe" / "hexdbg-always_net10.0.json").is_file()
                and (dump / "probe" / "hexdbg_net10.0.json").is_file()
                and meta["func_eval"] == {"hexdbg/net10.0": "onRequest",
                                          "hexdbg-always/net10.0": "always"})
    loaded, missing = run.load_dump(dump, scenario, scenario["arms"])
    ok &= check("and reads it back under the same names",
                [n for n, _ in loaded] == run.arm_names(scenario) and missing == [])
    (dump / "probe" / "hexdbg-always_net10.0.json").unlink()
    loaded, missing = run.load_dump(dump, scenario, scenario["arms"])
    ok &= check("an archive without the arm loads the others and names the one it lacks",
                len(loaded) == 2 and missing == ["hexdbg-always/net10.0"])
    (box / "adjudications" / "probe.json").unlink()
    (box / "P.cs").write_text("class P {}\n")
    scenario_path.write_text(json.dumps(dict(scenario, project=".", source="P.cs",
                                             breakpoints=[])))
    buf = io.StringIO()
    with contextlib.redirect_stdout(buf):
        code = run.main([str(scenario_path), "--from-dump", str(dump)])
    ok &= check("and --from-dump over it says which arm it could not compare, and exits "
                "'unavailable', not green",
                code == 2 and "NOTE no capture for hexdbg-always/net10.0" in buf.getvalue())
    (dump / "probe" / "netcoredbg_net10.0.json").unlink()
    try:
        run.load_dump(dump, scenario, scenario["arms"])
        no_base = False
    except RuntimeError:
        no_base = True
    ok &= check("but one without the base arm is an error: every pairing is against it", no_base)

    # --- stale: an entry under the always pairing, over an archive without the arm, is
    #     not judged rather than stale
    present, missing = stale._load(dump / "probe", scenario)
    ok &= check("stale names the arm an archive lacks",
                missing == ["netcoredbg/net10.0", "hexdbg-always/net10.0"])
    store = diffing.Adjudications(box / "none.json")
    store.record("k", worse, always_pair, "gap", "n")
    stale.ask(store, [("netcoredbg/net10.0", capture_of("1")), ("hexdbg/net10.0", capture_of("1"))])
    found = store.stale()
    ok &= check("and an always-pair entry over it is listed not judged, never stale",
                found["entries"] == [] and always_pair in found["unjudged_pairs"])

    # --- crossdiff: an arm in one archive only is said, scenario by scenario and at the end
    def archive(root, platform, arms):
        d = root / "probe"
        d.mkdir(parents=True, exist_ok=True)
        (d / "_meta.json").write_text(json.dumps({"scenario": "probe", "platform": platform,
                                                   "func_eval": {a: m for a, m in arms.items() if m}}))
        for arm in arms:
            (d / (arm.replace("/", "_") + ".json")).write_text(json.dumps(capture_of("1")))
        return root
    new = archive(box / "new", "linux-x86_64", {"netcoredbg/net10.0": None,
                                                "hexdbg/net10.0": "onRequest",
                                                "hexdbg-always/net10.0": "always"})
    old = archive(box / "old", "darwin-arm64", {"netcoredbg/net10.0": None,
                                                "hexdbg/net10.0": "onRequest"})
    buf = io.StringIO()
    with contextlib.redirect_stdout(buf):
        code = crossdiff.compare(old, new, str(box / "platform.json"), crossdiff._Accept())
    out = buf.getvalue()
    ok &= check("crossdiff names an arm only one archive has, and does not fail the shared ones",
                code == 0 and f"hexdbg-always/net10.0 is only in {new}" in out
                and "hexdbg-always/net10.0 was not compared in 1 scenario(s)" in out
                and "hexdbg/net10.0 on darwin-arm64 vs linux-x86_64" in out)
    ok &= check("and never pairs the always arm with the default arm across archives",
                "hexdbg-always/net10.0 on" not in out)
    older = archive(box / "older", "win32-AMD64", {"netcoredbg/net10.0": None, "hexdbg/net10.0": None})
    buf = io.StringIO()
    with contextlib.redirect_stdout(buf):
        crossdiff.compare(older, new, str(box / "platform.json"), crossdiff._Accept())
    ok &= check("and says when only one side records the hexdbg arm's func-eval mode",
                "only linux-x86_64 records a func-eval mode (onRequest)" in buf.getvalue())
    shutil.rmtree(box, ignore_errors=True)
    return ok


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
        "source": "Program.cs",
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
    # A marker names a line of the scenario's OWN source. sharpdbg attributes decompiled
    # CoreLib lines to runtime frames, and one of them sat at line 31 of another file
    # while the program's line 31 was a marker: the landing read as being on the marker.
    ok &= check("a marker is a line of the scenario's own file",
                capture._marker_at(scenario, 20, "Program.cs") == "BREAK2")
    ok &= check("and the same line number in a runtime source is not on it",
                capture._marker_at(scenario, 20, "AsyncTaskMethodBuilder.cs") is None)
    ok &= check("while a frame with no source name still matches by line",
                capture._marker_at(scenario, 20, None) == "BREAK2")
    # A second file with the SAME name in another folder (netcoredbg's resolve test keeps
    # one on purpose) is told apart by the project-relative path the capture records.
    ok &= check("a same-named file in another folder is not the scenario's source",
                capture._marker_at(scenario, 20, "folder/Program.cs") is None
                and capture._marker_at(scenario, 20, "Program.cs") == "BREAK2")
    import os as _os
    here = _os.path.abspath("proj")
    ok &= check("a frame's source under the project is named relative to it",
                capture._relative_source(
                    {"path": _os.path.join(here, "folder", "Program.cs"), "name": "Program.cs"},
                    here) == "folder/Program.cs")
    ok &= check("and one outside the project by its name",
                capture._relative_source({"path": "/_/src/libraries/X.cs", "name": "X.cs"}, here)
                == "X.cs")
    ok &= check("a per-platform path spelling picks this platform's",
                capture._spelling({"win32": "A", "default": "B"})
                == ({"win32": "A"}.get(capture.sys.platform, "B"))
                and capture._spelling("plain") == "plain")

    # --- a breakpoint with a `path` goes out in its own setBreakpoints, under the
    #     spelling the scenario wrote (joined, never normalised: how the adapter resolves
    #     `../Program.cs` is the question), and its answer says which path it was asked
    #     under. The scenario's own document still goes first, so a capture without paths
    #     is unchanged.
    spelled = _run_fake_scenario([[FRAME]], path="../Program.cs")
    sets = [a for c, a in LAST_CLIENT.requests if c == "setBreakpoints"]
    ok &= check("a path entry is sent as its own document, after the scenario's own",
                len(sets) == 2 and sets[0]["source"]["name"] == "Program.cs"
                and sets[0]["breakpoints"] == [] and sets[1]["breakpoints"] == [{"line": 10}])
    ok &= check("under the spelling as written, not a normalised one",
                sets[1]["source"]["path"].replace("\\", "/").endswith("../Program.cs")
                and sets[1]["source"]["name"] == "Program.cs")
    ok &= check("and the answer records the spelling it was asked under",
                spelled.data["breakpoints"] == [{"verified": True, "line": 10, "message": None,
                                                 "path": "../Program.cs", "source": None}])
    plain = _run_fake_scenario([[FRAME]])
    ok &= check("while an entry without a path records exactly what it always did",
                plain.data["breakpoints"] == [{"verified": True, "line": 10, "message": None}])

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

    # --- a truncated address is not an address that moved (2026-11-13). netcoredbg prints a
    #     native-sized integer from its low 32 bits; the values are per-process addresses, so
    #     the rows were judged by a path rule ("a code address differs between runs"), and a
    #     rule cannot see that one side is 0x5d2d543e and the other 0x7ffd5d2d543e. The win-x64
    #     archive held 152 such rows, every one blessed `expected`. Magnitude is the evidence
    #     the digits cannot be: one side in 32 bits and the other not is never "it moved".
    def thrown(ip, kind="nuint", name="_ipForWatsonBuckets"):
        return {"stops": [{"scopes": [{"name": "Locals", "variables": [
            {"name": "error", "value": "{System.Exception}", "type": "System.Exception",
             "children": [{"name": name, "value": ip, "type": kind}]}]}]}]}

    def values(left, right):
        # The value rows only: netcoredbg spells the type UIntPtr and the others nuint,
        # a row of its own with its own judgement.
        return [f for f in diffing.diff(left, right) if f["path"].endswith(".value")]
    address_rule = [{"pattern": "*.children[*:_ipForWatsonBuckets].value", "verdict": "expected",
                     "note": "a code address differs between runs"}]
    moved = values(thrown("140726166574142"), thrown("140726166705214"))
    cut = values(thrown("1563251774", "UIntPtr"), thrown("140726166574142"))
    cut_again = values(thrown("26432978", "UIntPtr"), thrown("140711535980862"))
    ok &= check("an address that moved between two processes is still the rule's",
                len(moved) == 1 and len(diffing.triage(moved, "p", Store(address_rule))["judged"]) == 1)
    ok &= check("an address cut to 32 bits beside a whole one is not: no rule judges it",
                len(cut) == 1 and len(diffing.triage(cut, "p", Store(address_rule))["untriaged"]) == 1)
    signed = values(thrown("-2147483647", "IntPtr"), thrown("6442450945", "nint"))
    ok &= check("nor one that came back negative (0x180000001 read as an int)",
                len(diffing.triage(signed, "p", Store(address_rule))["untriaged"]) == 1)
    both_cut = values(thrown("1563251774", "UIntPtr"), thrown("26432978", "UIntPtr"))
    unset = values(thrown("0", "UIntPtr"), thrown("140726166574142"))
    ok &= check("two cut addresses, and an unset field beside a set one, are left to the rule",
                len(diffing.triage(both_cut + unset, "p", Store(address_rule))["judged"]) == 2)
    counter = values(thrown("4294967000", "long"), thrown("4294968000", "long"))
    ok &= check("a long is not pointer-sized: a counter either side of 2^32 is left to its rule",
                len(diffing.triage(counter, "p", Store(address_rule))["judged"]) == 1)
    ok &= check("its fingerprint is taken on the width classes, so the next process's digits match it",
                diffing.fingerprint(cut[0], "p") == diffing.fingerprint(cut_again[0], "p"))
    ok &= check("and on nothing else: the same path with both sides whole is another item",
                diffing.fingerprint(cut[0], "p") != diffing.fingerprint(moved[0], "p")
                and diffing.fingerprint(cut[0], "p") != diffing.fingerprint(both_cut[0], "p"))
    widths = diffing.Adjudications(Path("does-not-exist.json"))
    widths.rules = list(address_rule)
    recorded = diffing.triage(cut, "p", widths)["untriaged"][0]
    widths.record(recorded["key"], recorded, "p", "gap", "netcoredbg shows the low 32 bits")
    ok &= check("recorded once as a gap, it is judged by its entry in every later process",
                [j["verdict"] for j in diffing.triage(cut_again, "p", widths)["judged"]] == ["gap"])
    ok &= check("the entry says what it matches, not one process's digits",
                widths.entries[recorded["key"]]["left"] == diffing.NARROW
                and widths.entries[recorded["key"]]["right"] == diffing.WIDE)
    pinned = diffing.Adjudications(Path("does-not-exist.json"))
    plain = {k: v for k, v in cut[0].items() if k != "widths"}
    pinned.record(diffing.fingerprint(plain, "p"), plain, "p", "gap", "a constant the corpus pins")
    ok &= check("an entry recorded on the values themselves still judges its row, and only its row",
                [j["verdict"] for j in diffing.triage(cut, "p", pinned)["judged"]] == ["gap"]
                and len(diffing.triage(cut_again, "p", pinned)["untriaged"]) == 1)
    widths.matched_entries.clear()
    widths.seen("p")
    fixed = diffing.triage(moved, "p", widths)
    ok &= check("and the day the arm shows the whole value the row is the rule's and the entry stale",
                [j["verdict"] for j in fixed["judged"]] == ["expected"]
                and [key for key, _ in widths.stale()["entries"]] == [recorded["key"]])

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

    # --- a step script records one landing per step, in order, named by marker.
    #     Where a step lands is the answer, so the landings are diffed positionally and
    #     the marker is what makes a landing legible after the program is edited.
    stepped = _run_fake_scenario(
        [[frame_at(10)], [frame_at(20), frame_at(10)], [frame_at(30)]],
        steps=["in", "out"])
    landings = stepped.data["stops"][0].get("steps", [])
    ok &= check("a step script records one landing per step",
                [l["request"] for l in landings] == ["in", "out"])
    ok &= check("and names each landing by its marker",
                [l["marker"] for l in landings] == ["INSIDE", "AFTER"])
    ok &= check("and records the frame depth, which is what separates in from over",
                [len(l["frames"]) for l in landings] == [2, 1])
    ok &= check("a step landing does not expand the variables tree",
                "scopes" not in landings[0] and "evaluate" not in landings[0])

    # --- a step that produces no stop -- stepping off the end of the program -- is a real
    #     answer, and must be recorded rather than hung on or dropped.
    ended = _run_fake_scenario([[frame_at(10)], [frame_at(20)]], steps=["in", "over"])
    landings = ended.data["stops"][0]["steps"]
    ok &= check("a step with no stop is recorded, not swallowed",
                len(landings) == 2 and landings[1]["reason"] == "<no stop>")

    # --- an arm whose program ends before a stop it is still owed must say so and move
    #     on, not wait out a timeout. sharpdbg ignores stopAtEntry, so on a ported test
    #     that declares no breakpoints it runs straight to exit: a full 60s of silence on
    #     every run, for a finding already recorded. DAP says `terminated`/`exited` when
    #     the program ends and no `stopped` can follow, so the wait listens for both.
    early = _run_fake_scenario([[FRAME]], ends=True, stops=2)
    ok &= check("a program that ends before an owed stop is recorded, not timed out",
                early.data.get("exited_before_stop") is True and early.data["errors"] == [])
    ok &= check("and the stops it did make are kept",
                len(early.data["stops"]) == 1)
    never = _run_fake_scenario([], ends=True, stops=1)
    ok &= check("an arm that never stops at all records that and no error",
                never.data.get("exited_before_stop") is True and never.data["errors"] == []
                and never.data["stops"] == [])
    ok &= check("a run that made every stop it was owed does not carry the field",
                "exited_before_stop" not in clean.data)
    silent = _run_fake_scenario([], stops=1)
    ok &= check("an adapter that says nothing at all is still an error, not an early exit",
                "exited_before_stop" not in silent.data and len(silent.data["errors"]) == 1)

    # --- a step that runs the program out is the adapter answering, and is told apart
    #     from a step the adapter never answers.
    ran_out = _run_fake_scenario([[frame_at(10)]], steps=["over", "over"], ends=True)
    landings = ran_out.data["stops"][0]["steps"]
    ok &= check("a step that ends the program lands on <exited>",
                len(landings) == 1 and landings[0]["reason"] == "<exited>")
    ok &= check("and the run does not then wait for a stop it is no longer owed",
                ran_out.data["errors"] == [] and "exited_before_stop" not in ran_out.data)

    # --- `landing_evaluate`: expressions asked at every landing of a step script, for a
    #     value that exists only after a step -- `$returnValue` after a step out. Opt-in:
    #     a scenario that does not ask must send exactly the requests it sent before the
    #     knob existed, and record exactly the landing it recorded.
    inside = dict(frame_at(20), id=2)
    script = [{"frames": [frame_at(10)], "values": {"$returnValue": "0"}},
              {"frames": [inside, frame_at(10)], "values": {}},
              {"frames": [frame_at(30)], "values": {"$returnValue": "5"}}]
    asked = _run_fake_scenario(script, steps=["in", "out"],
                               fields={"landing_evaluate": ["$returnValue"]})
    landings = asked.data["stops"][0]["steps"]
    ok &= check("landing_evaluate is asked at every landing, in the stop's shape",
                [l.get("evaluate") for l in landings] == [
                    {"$returnValue": {"success": False, "result": None, "type": None,
                                      "presentationHint": None,
                                      "message": "no '$returnValue' here"}},
                    {"$returnValue": {"success": True, "result": "5", "type": "int",
                                      "presentationHint": None, "message": None}}])
    frames_asked = [a.get("frameId") for c, a in LAST_CLIENT.requests if c == "evaluate"]
    ok &= check("and in the top frame the step landed in, not the breakpoint's",
                frames_asked[-2:] == [2, 1])
    ok &= check("the breakpoint stop itself does not ask landing_evaluate",
                asked.data["stops"][0]["evaluate"] == {})
    plain = _run_fake_scenario(script, steps=["in", "out"],
                               fields={"evaluate": ["$returnValue"]})
    plain_requests = [c for c, _a in LAST_CLIENT.requests]
    ok &= check("a breakpoint's own evaluate list is not asked at its landings",
                all("evaluate" not in l for l in plain.data["stops"][0]["steps"])
                and plain.data["stops"][0]["evaluate"]["$returnValue"]["result"] == "0")
    ok &= check("and without the knob the landings send no evaluate and no extra stackTrace",
                plain_requests.count("evaluate") == 1 and plain_requests.count("stackTrace") == 3)
    unasked = _run_fake_scenario(
        [[frame_at(10)], [frame_at(20), frame_at(10)], [frame_at(30)]], steps=["in", "out"])
    ok &= check("a scenario that does not opt in records a byte-identical capture",
                unasked.data == stepped.data)
    entry = _run_fake_scenario(
        [{"reason": "entry", "frames": [frame_at(10)]},
         {"reason": "step", "frames": [frame_at(20)], "values": {"x": "1"}}],
        stops=1, scenario_fields={"entry_steps": ["over"], "landing_evaluate": ["x"]})
    ok &= check("a scenario-wide landing_evaluate reaches the landings of entry steps",
                entry.data["stops"][0]["steps"][0].get("evaluate", {}).get("x", {}).get("result") == "1")
    other = _run_fake_scenario(
        [script[0], script[1], dict(script[2], values={"$returnValue": "6"})],
        steps=["in", "out"], fields={"landing_evaluate": ["$returnValue"]})
    found = diffing.diff(normalize.normalize(asked.data["stops"]),
                         normalize.normalize(other.data["stops"]))
    ok &= check("the differ catches a landing value that changed",
                [f["path"] for f in found] == ["[0].steps[1].evaluate.$returnValue.result"])
    frameless = _run_fake_scenario([[frame_at(10)], []], steps=["over"],
                                   fields={"landing_evaluate": ["x"]})
    ok &= check("a landing with no frame records no evaluate and asks nothing",
                "evaluate" not in frameless.data["stops"][0]["steps"][0]
                and not any(c == "evaluate" for c, _a in LAST_CLIENT.requests))
    died = _run_fake_scenario(
        [[frame_at(10)], [frame_at(20)], [frame_at(30)]], steps=["over", "over"],
        fields={"landing_evaluate": ["boom"]}, dies_on=("evaluate", "boom"))
    landings = died.data["stops"][0].get("steps", []) if died.data["stops"] else []
    ok &= check("an adapter dying under a landing evaluation is recorded on that landing",
                len(landings) == 1 and landings[0].get("adapter_exited")
                and landings[0]["evaluate"]["boom"].get("adapter_exited") is True)
    ok &= check("and the script stops there, the run's one error",
                len(died.data["errors"]) == 1)

    # --- a set script: each step records the response *and* what the debugger shows
    #     afterwards, because an adapter can answer success and change nothing, or refuse
    #     and change it anyway. Steps are stateful and run in order after the tree is
    #     captured, so the tree is the before-state and each read-back the after-state.
    changed = _run_fake_scenario([[FRAME]], sets=[
        {"name": "total", "value": "42"},
        {"in": "Locals/chain", "name": "Name", "value": '"x"'},
        {"name": "total", "value": "bad"},
        {"expression": "total", "value": "7"},
        {"in": "Locals/nowhere", "name": "z", "value": "1"},
    ])
    sets = changed.data["stops"][0].get("set", {})
    ok &= check("a set records the response and reads the variable back",
                sets.get("Locals:total = 42", {}).get("success") is True
                and sets["Locals:total = 42"]["readback"]["value"] == "42")
    ok &= check("a container path is walked down the variables tree",
                sets.get('Locals/chain:Name = "x"', {}).get("readback", {}).get("value") == '"x"')
    ok &= check("a refused set keeps its message, and the read-back shows it did nothing",
                sets.get("Locals:total = bad", {}).get("success") is False
                and "cannot convert" in sets["Locals:total = bad"]["message"]
                and sets["Locals:total = bad"]["readback"]["value"] == "42")
    ok &= check("a setExpression step is recorded the same way",
                sets.get("total = 7", {}).get("success") is True
                and sets["total = 7"]["readback"]["value"] == "7")
    ok &= check("a container that does not exist is an entry, not a failed capture",
                sets.get("Locals/nowhere:z = 1", {}).get("success") is False
                and "nowhere" in sets["Locals/nowhere:z = 1"]["message"]
                and changed.data["errors"] == [])
    before = changed.data["stops"][0]["scopes"][0]["variables"][0]
    ok &= check("the variables tree is captured before any set runs",
                before["name"] == "total" and before["value"] == "1")
    ok &= check("a stop with no set script does not carry the field",
                "set" not in clean.data["stops"][0])
    moved_value = _run_fake_scenario([[FRAME]], sets=[{"name": "total", "value": "42"}])
    moved_value.data["stops"][0]["set"]["Locals:total = 42"]["readback"]["value"] = "41"
    found = diffing.diff(normalize.normalize(changed.data["stops"][0]["set"]),
                         normalize.normalize(moved_value.data["stops"][0]["set"]))
    ok &= check("a read-back that differs is caught, and the divergence names the assignment",
                any("total = 42" in item["path"] and "readback" in item["path"]
                    for item in found))

    # --- an adapter that dies under a request. sharpdbg exits on setVariable with
    #     NotImplementedException. The step that did it is the finding, so it must be
    #     named in the record; nothing after it can be asked, so nothing after it is; and
    #     it is one error on the capture, not one per remaining step.
    died = _run_fake_scenario([[FRAME], [FRAME]], sets=[
        {"name": "total", "value": "42"},
        {"name": "total", "value": "kill"},
        {"name": "total", "value": "43"},
    ], dies_on=("setVariable", "kill"))
    sets = died.data["stops"][0].get("set", {}) if died.data["stops"] else {}
    ok &= check("the step that killed the adapter is recorded and named",
                sets.get("Locals:total = kill", {}).get("adapter_exited") is True
                and "setVariable" in sets["Locals:total = kill"]["message"])
    ok &= check("and nothing after it is asked",
                "Locals:total = 43" not in sets and len(sets) == 2)
    ok &= check("the stop it died in is kept, with the sets made before it",
                len(died.data["stops"]) == 1 and sets["Locals:total = 42"]["success"] is True
                and bool(died.data["stops"][0].get("adapter_exited")))
    ok &= check("and the capture carries one error, naming the request",
                len(died.data["errors"]) == 1 and "setVariable" in died.data["errors"][0]["error"])

    # --- a capture against itself. netcoredbg answers a property set with the value from
    #     before the assignment, on both runtimes, so no arm-vs-arm diff can see it. The
    #     check is narrow on purpose: both halves succeeded and disagree.
    def stop_with(step):
        return {"stops": [{"marker": "BREAK1", "set": {"Locals:p = 2": step}}]}
    lied = stop_with({"success": True, "value": "1",
                      "readback": {"success": True, "value": "2"}})
    found = diffing.self_check(lied)
    ok &= check("a response that disagrees with the read-back is reported",
                len(found) == 1 and found[0]["kind"] == "self"
                and found[0]["left"] == "'1'" and found[0]["right"] == "'2'")
    ok &= check("and the path names the assignment",
                found[0]["path"] == ".stops[0].set.Locals:p = 2")
    ok &= check("a consistent set is not",
                diffing.self_check(stop_with({"success": True, "value": "2",
                                              "readback": {"success": True, "value": "2"}})) == [])
    ok &= check("a refused set is not, whatever the read-back shows",
                diffing.self_check(stop_with({"success": False, "message": "",
                                              "readback": {"success": True, "value": "2"}})) == [])
    ok &= check("nor a set whose read-back failed",
                diffing.self_check(stop_with({"success": True, "value": "1",
                                              "readback": {"success": False, "message": "gone"}})) == [])
    ok &= check("and a self finding is judged through the same store, under its own pair",
                len(diffing.triage(found, "netcoredbg/net10.0 (self)", Store([]))["untriaged"]) == 1
                and len(diffing.triage(found, "netcoredbg/net10.0 (self)", Store([
                    {"pattern": "*.set.*", "pair": "* (self)", "verdict": "gap",
                     "note": "known lag"}]))["judged"]) == 1)

    # --- the stale report: what the store holds that nothing could match any more.
    #     A green run cannot show it, which is the point of asking the store afterwards.
    live = {"path": ".a.value", "kind": "value", "left": "1", "right": "2"}
    store = diffing.Adjudications(Path("does-not-exist.json"))
    store.record(diffing.fingerprint(live, "p"), live, "p", "gap", "still true")
    store.record("dead0000dead0000", {"path": ".gone", "left": "x", "right": "y"},
                 "p", "gap", "was true once")
    store.record("racy0000racy0000", {"path": ".racy", "left": "x", "right": "y"},
                 "p", "flaky", "one run in eight")
    store.record("other000other000", {"path": ".a.value", "left": "1", "right": "2"},
                 "q", "gap", "another pairing")
    store.add_rule("*.handle", "p", "expected", "matches nothing now")
    store.add_rule("*.a.*", "q", "expected", "for a pairing not compared")
    store.seen("p")
    diffing.triage([live], "p", store)
    stale = store.stale()
    ok &= check("an entry nothing matched under a compared pairing is stale",
                [key for key, _ in stale["entries"]] == ["dead0000dead0000"])
    ok &= check("a matched entry is not",
                diffing.fingerprint(live, "p") in store.matched_entries)
    ok &= check("a flaky entry is listed apart and never counted stale",
                [key for key, _ in stale["flaky"]] == ["racy0000racy0000"])
    ok &= check("an entry under a pairing never compared is unjudged, not stale",
                stale["unjudged_pairs"] == ["q"])
    ok &= check("a rule that matched nothing under a compared pairing is stale, "
                "one scoped to an uncompared pairing is not",
                [index for index, _ in stale["rules"]] == [0])
    store.seen("q")
    diffing.triage([live], "q", store)
    ok &= check("comparing that pairing makes its unmatched entry stale and its rule matched",
                sorted(key for key, _ in store.stale()["entries"]) == ["dead0000dead0000", "other000other000"]
                and [index for index, _ in store.stale()["rules"]] == [0])
    ok &= check("prune drops exactly what it is given and reports the count",
                store.prune(["dead0000dead0000", "never-there"]) == 1
                and "dead0000dead0000" not in store.entries and len(store.entries) == 3)

    # --- paths_of names every location the differ could, labelled the differ's way, so
    #     a stale entry can be told apart by whether its location still exists at all
    known = diffing.paths_of(CAPTURE)
    ok &= check("paths_of lists the root, containers and leaves with the differ's labels",
                "." in known and ".stops" in known
                and ".stops[0].scopes[0:Locals].variables[1:numbers].children[0:[0]].value" in known)
    ok &= check("and not a location the capture does not have",
                ".breakpoints[0].verified" not in known
                and ".stops[0].scopes[0:Locals].variables[9:nothing].value" not in known)

    # --- and the differ has to catch a landing that moved
    moved = _run_fake_scenario(
        [[frame_at(10)], [frame_at(30), frame_at(10)], [frame_at(30)]],
        steps=["in", "out"])
    found = diffing.diff(normalize.normalize(stepped.data["stops"]),
                         normalize.normalize(moved.data["stops"]))
    ok &= check("a step that landed somewhere else is caught",
                any(".steps[0].marker" in item["path"] for item in found))

    bad = _run_fake_scenario([[frame_at(10)], [frame_at(20)]], steps=["sideways"])
    ok &= check("an unknown step name is an error, not a silently skipped step",
                any("sideways" in err["error"] for err in bad.data["errors"]))

    # --- stops are keyed on their marker, for the same reason members are keyed on name:
    #     when the two arms did not stop in the same places, descending positionally
    #     compares one breakpoint against another and reports a wall of divergences about
    #     nothing. netcoredbg stepping past a property getter produces exactly that.
    mine = [{"marker": "a", "reason": "breakpoint"}, {"marker": "b", "reason": "breakpoint"}]
    theirs = [{"marker": "a", "reason": "breakpoint"}, {"marker": "x", "reason": "step"},
              {"marker": "b", "reason": "breakpoint"}]
    found = diffing.diff({"stops": mine}, {"stops": theirs})
    ok &= check("a differing set of stops is reported once, as membership",
                len(found) == 1 and found[0]["kind"] == "members")
    ok &= check("and the stop that is only on one side is named",
                "x" in found[0]["right"])
    same = [{"marker": "a", "reason": "breakpoint"}, {"marker": "b", "reason": "step"}]
    found = diffing.diff({"stops": mine}, {"stops": same})
    ok &= check("but when both arms stopped in the same places, values are still compared",
                len(found) == 1 and found[0]["path"] == ".stops[1].reason")

    # --- a step script can walk onto a breakpoint the run had not reached yet. Execution
    #     is then already stopped there, so continuing never fires it, and the stop budget
    #     has to account for it or the run waits out a timeout for a stop that cannot come.
    #     netcoredbg stepping straight past a property getter does exactly this.
    walked = _run_fake_scenario([[frame_at(10)], [frame_at(20)]],
                                steps=["over"], also_break_at={20: "INSIDE"})
    ok &= check("a step that walks onto a later breakpoint does not hang the run",
                walked.data["errors"] == [])
    ok &= check("and the breakpoint it walked onto is not captured twice",
                len(walked.data["stops"]) == 1
                and walked.data["stops"][0]["steps"][0]["marker"] == "INSIDE")

    # --- absolute paths are machine-specific, and until they were stripped from INSIDE a
    #     string every judgement about an exception value was too: adjudicated on Windows,
    #     untriaged on macOS, for a difference that is not about a debugger. The risk of
    #     the fix is the opposite one, so control both directions.
    trace = ("System.InvalidOperationException: boom\n"
             "   at Graphs.Program.Boom(Int32 id) in {root}/corpus/Graphs/Program.cs:line 55")
    win = normalize.normalize({"value": trace.format(root="F:\\ru\\hexdbg\\difftest")})
    mac = normalize.normalize({"value": trace.format(root="/Users/ab/repos/hexdbg/difftest")})
    ok &= check("the same stack trace normalises alike on Windows and macOS", win == mac)
    ok &= check("and the file name survives, because a divergence could be about it",
                "Program.cs:line 55" in win["value"])
    ok &= check("as does the exception type and message",
                "InvalidOperationException: boom" in win["value"])
    ok &= check("a different source FILE still diverges",
                normalize.normalize({"value": "at X in /a/Other.cs:line 55"}) != mac)
    ok &= check("a different LINE in the same file still diverges",
                normalize.normalize({"value": trace.format(root="/x") + "9"}) != mac)
    ok &= check("a module-qualified frame name keeps its module",
                normalize.normalize({"name": "/build/out/Graphs.dll!Graphs.Program.Main()"})
                == {"name": "Graphs.dll!Graphs.Program.Main()"})
    ok &= check("CRLF and LF in a rendered value normalise alike",
                normalize.normalize({"value": "a\r\nb"}) == normalize.normalize({"value": "a\nb"}))
    ok &= check("but the line break itself is not erased",
                normalize.normalize({"value": "a\r\nb"}) == {"value": "a\nb"})
    # netcoredbg renders a string with C# escapes, so the line ending arrives as the four
    # characters backslash-r-backslash-n; the first real crossdiff (2026-09-05) found
    # every one of its exception strings diverging on that alone.
    ok &= check("an ESCAPED CRLF normalises like an escaped LF",
                normalize.normalize({"value": '"a\\r\\nb"'})
                == normalize.normalize({"value": '"a\\nb"'}))
    ok &= check("and an escaped line break is still there afterwards",
                normalize.normalize({"value": '"a\\r\\nb"'}) != normalize.normalize({"value": '"ab"'}))
    ok &= check("a value that merely contains a slash is left alone",
                normalize.normalize({"value": "3/4"}) == {"value": "3/4"})
    # The capture names a frame's file relative to the project, and a second file with
    # the same name in a subfolder is exactly what that spelling tells apart; only an
    # absolute or here-relative path is the machine's and folded to the name.
    ok &= check("a bare project-relative path is kept whole",
                normalize.normalize({"source": "folder/Program.cs"}) == {"source": "folder/Program.cs"})
    ok &= check("while absolute and here-relative paths still fold to the file name",
                normalize.normalize({"a": "/x/y/folder/Program.cs", "b": "C:/x/folder/Program.cs",
                                     "c": "../x/folder/Program.cs", "d": "./folder/Program.cs"})
                == {"a": "Program.cs", "b": "Program.cs", "c": "Program.cs", "d": "Program.cs"})
    ok &= check("and an absolute path embedded in a sentence folds too",
                normalize.normalize({"v": "at X in /u/ab/p/Program.cs:line 5"})
                == {"v": "at X in Program.cs:line 5"})
    ok &= check("and a native library's probed path folds to its name, the checkout's included",
                normalize.normalize({"v": "load\n/home/u/wt/corpus/M/bin/lib.so: cannot open"})
                == {"v": "load\nlib.so: cannot open"})
    ok &= check("and the loader's extensionless probe path folds to its name",
                normalize.normalize({"v": "x\n/root/.dotnet/shared/A/10.0.13/libfoo: cannot open shared object file: No such"})
                == {"v": "x\nlibfoo: cannot open shared object file: No such"})
    ok &= check("but an absolute path in other text is left alone",
                normalize.normalize({"v": "/home/u/data/thing: is here"}) == {"v": "/home/u/data/thing: is here"})

    # --- the async-continuation flake rule. A rule is the dangerous kind of adjudication,
    #     so pin what it covers AND what it must not: runtime plumbing is quarantined, the
    #     frames of the program under test stay value-checked, and the frame COUNT stays
    #     visible because a name pattern cannot express it.
    threading = "*frames[*:System.Threading.*"
    runtime = "*frames[*:System.Runtime.*"
    ok &= check("the flake rule covers a threading frame's name",
                diffing.path_matches(
                    ".stops[2].frames[1:System.Threading.ExecutionContext.RunInternal()].name",
                    threading))
    ok &= check("and the same frame reached through a step landing",
                diffing.path_matches(
                    ".stops[2].steps[0].frames[4:System.Threading.Tasks.Task.RunContinuations()].name",
                    threading))
    ok &= check("and a builder frame under System.Runtime",
                diffing.path_matches(
                    ".stops[3].frames[2:System.Runtime.CompilerServices.AsyncMethodBuilderCore.Start()].line",
                    runtime))
    ok &= check("but NOT a frame of the program under test",
                not diffing.path_matches(
                    ".stops[2].frames[0:Stepping.Program.<Main>d__0.MoveNext()].name", threading)
                and not diffing.path_matches(
                    ".stops[2].frames[0:Stepping.Program.<Main>d__0.MoveNext()].name", runtime))
    ok &= check("and NOT the frame count, which stays visible once per stop",
                not diffing.path_matches(".stops[2].frames", threading)
                and not diffing.path_matches(".stops[2].frames", runtime))
    ok &= check("and NOT a variable that merely mentions the namespace",
                not diffing.path_matches(
                    ".stops[2].scopes[0:Locals].variables[0:System.Threading.Thread].value",
                    threading))

    # --- the platform axis, offline. This is the comparison running the suite on two
    #     machines cannot make: each arm against ITSELF across platforms. Worth controls
    #     because the failure mode is silence -- a mismatched layout compares nothing and
    #     reports green.
    import json as _json, shutil as _shutil, tempfile as _tempfile
    from difftest import crossdiff

    def _archive(root, platform, value, scenario="basics"):
        d = pathlib.Path(root) / scenario
        d.mkdir(parents=True, exist_ok=True)
        (d / "_meta.json").write_text(_json.dumps(
            {"scenario": scenario, "platform": platform}))
        (d / "netcoredbg_net10.0.json").write_text(_json.dumps(
            {"stops": [{"marker": "probe", "value": value}]}))
        return pathlib.Path(root)

    box = _tempfile.mkdtemp()
    left = _archive(pathlib.Path(box) / "linux", "linux-x86_64", "1")
    right = _archive(pathlib.Path(box) / "mac", "darwin-arm64", "2")
    same = _archive(pathlib.Path(box) / "mac2", "darwin-arm64", "1")
    quiet = crossdiff._Accept()

    import io as _io, contextlib as _ctx
    def _run(a, b):
        buf = _io.StringIO()
        with _ctx.redirect_stdout(buf):
            code = crossdiff.compare(a, b, str(pathlib.Path(box) / "adj.json"), quiet)
        return code, buf.getvalue()

    code, out = _run(left, right)
    ok &= check("a cross-platform divergence in the same arm is caught", code == 1)
    ok &= check("and each side is named by its platform, not its directory",
                "linux-x86_64" in out and "darwin-arm64" in out)
    code, _ = _run(left, same)
    ok &= check("two platforms that agree are green", code == 0)
    code, out = _run(left, _archive(pathlib.Path(box) / "other", "linux-x86_64", "1",
                                    scenario="graphs"))
    ok &= check("no shared scenario is an error, not a silent green", code == 2)

    # --accept on the platform axis goes through the same report_pair as the arm axis,
    # which reads run.py's whole flag set; the first real one died on a missing attribute.
    def _accept(a, b, **kw):
        buf = _io.StringIO()
        with _ctx.redirect_stdout(buf):
            code = crossdiff.compare(a, b, str(pathlib.Path(box) / "adj.json"),
                                     crossdiff._Accept(**kw))
        return code, buf.getvalue()

    code, out = _accept(left, right, note="probe", only=["*.nothing"])
    ok &= check("an --accept-only that matches nothing records nothing",
                code == 1 and "recorded" not in out)
    code, out = _accept(left, right, note="probe", only=["*.value"], pair="*netcoredbg*",
                        left="*1*", right="*2*")
    ok &= check("an --accept-only glob with pair and value globs records the entry",
                code == 0 and "recorded 1" in out)
    code, _ = _run(left, right)
    ok &= check("and the pairing is green afterwards", code == 0)
    adj = _json.loads((pathlib.Path(box) / "adj.json").read_text())
    ok &= check("as an entry keyed on the pairing, not a rule",
                len(adj["entries"]) == 1 and adj["rules"] == []
                and "linux-x86_64 vs darwin-arm64" in next(iter(adj["entries"].values()))["pair"])
    _shutil.rmtree(box, ignore_errors=True)

    ok &= _func_eval_arm_controls()
    ok &= _corpus_build_lock_controls()

    # --- the DAP client hands an event out once. An adapter may write `stopped` before its
    # `next` response (hexdbg did, under load); the event is then already in `_seen` when
    # the step's wait comes, and the same dict is still in the queue. Before this control
    # the next wait took it from the queue a second time and asked a running program for
    # its stack -- the "stackTrace failed: the program is running" divergences on linux-arm64.
    client = dapclient.DapClient.__new__(dapclient.DapClient)
    client._seen, client._seen_lock, client._events = [], dapclient.threading.Lock(), dapclient.queue.Queue()
    client._log, client._pending, client._closed = [], {}, False
    client._dispatch({"type": "event", "event": "stopped", "seq": 1, "body": {"reason": "step"}})
    first = client.wait_event("stopped", timeout=1)
    try:
        client.wait_event("stopped", timeout=0.2)
        twice = True
    except dapclient.DapTimeout:
        twice = False
    ok &= check("a stopped event consumed early is not returned again", first["seq"] == 1 and not twice)
    client._dispatch({"type": "event", "event": "output", "seq": 2, "body": {}})
    client._dispatch({"type": "event", "event": "stopped", "seq": 3, "body": {}})
    stop = client.wait_event(("stopped", "terminated"), timeout=1)
    ok &= check("an event that is not the one waited for stays available",
                stop["seq"] == 3 and client.wait_event("output", timeout=0.2)["seq"] == 2)

    # --- exception filters. A stop with reason `exception` carries the adapter's account
    #     of it; a run to exit captures every stop there is; a filter change declared for
    #     the n-th hit of a breakpoint is sent at that hit and no other, after the stop is
    #     recorded and before the resume. The dangerous silent failure is a change sent at
    #     the wrong hit: the code between two stops then runs under the wrong filter and
    #     the arms still agree with each other about the stops they produce.
    thrown = {"reason": "exception", "frames": [frame_at(20)], "text": "System.Exception",
              "exceptionInfo": {"exceptionId": "CLR/System.Exception", "breakMode": "always",
                                "description": "Exception thrown: 'System.Exception' in P.dll",
                                "details": {"fullTypeName": "System.Exception", "message": "boom",
                                            "stackTrace": "   at P.Main() in /x/Program.cs:line 20",
                                            "innerException": [{"fullTypeName": "System.IO.IOException",
                                                                "stackTrace": "irrelevant"}]}}}
    run = _run_fake_scenario([[frame_at(10)], thrown, [frame_at(10)], [frame_at(10)]],
                             ends=True, stops="until_exit",
                             filters_at=[{"hit": 2, "filters": ["all"]},
                                         {"hit": 3, "filters": [], "filterOptions": [
                                             {"filterId": "all", "condition": "!System.Exception"}]}],
                             initial_filters={"filters": ["user-unhandled"]})
    stops = run.data["stops"]
    ok &= check("a run to exit captures every stop and ends without being owed one",
                len(stops) == 4 and run.data["errors"] == [] and "exited_before_stop" not in run.data)
    info = stops[1].get("exceptionInfo") or {}
    ok &= check("an exception stop records the adapter's exceptionInfo",
                stops[1]["reason"] == "exception" and stops[1]["marker"] == "INSIDE"
                and info.get("breakMode") == "always"
                and info.get("details", {}).get("fullTypeName") == "System.Exception")
    ok &= check("with the inner exceptions kept and the rendered stack traces dropped",
                info.get("details", {}).get("innerException") == [{"fullTypeName": "System.IO.IOException"}]
                and "stackTrace" not in info.get("details", {}))
    ok &= check("and a breakpoint stop records none",
                "exceptionInfo" not in stops[0] and "text" not in stops[0])
    sent = [(i, a) for i, (c, a) in enumerate(LAST_CLIENT.requests) if c == "setExceptionBreakpoints"]
    order = [c for c, _ in LAST_CLIENT.requests]
    ok &= check("the scenario-wide filters are sent once, before configurationDone",
                len(sent) == 3 and sent[0][1] == {"filters": ["user-unhandled"]}
                and sent[0][0] < order.index("configurationDone")
                and run.data.get("exception_breakpoints", {}).get("success") is True)
    ok &= check("a filter change declared for a hit is sent at that hit, after its record",
                sent[1][1] == {"filters": ["all"]}
                and "exception_breakpoints" in stops[2] and "exception_breakpoints" not in stops[0]
                and stops[2]["exception_breakpoints"][0]["request"] == {"filters": ["all"]})
    ok &= check("an exception stop on the way does not count as a hit",
                "exception_breakpoints" not in stops[1]
                and stops[3]["exception_breakpoints"][0]["request"]["filterOptions"][0]["condition"]
                == "!System.Exception")
    continues = [i for i, c in enumerate(order) if c == "continue"]
    ok &= check("and it goes out before the resume it governs",
                continues[2] > sent[1][0] > continues[1])
    a = {"stops": [dict(stops[1])]}
    b = {"stops": [dict(stops[1], exceptionInfo=dict(info, breakMode="userUnhandled"))]}
    found = diffing.diff(normalize.normalize(a), normalize.normalize(b))
    ok &= check("a differing breakMode is one divergence at the exceptionInfo path",
                [f["path"] for f in found] == [".stops[0].exceptionInfo.breakMode"])
    refused = _run_fake_scenario([{"reason": "exception", "frames": [frame_at(20)]}], ends=True,
                                 stops="until_exit")
    ok &= check("an adapter that cannot answer exceptionInfo records the refusal, not a crash",
                refused.data["stops"][0]["exceptionInfo"].get("success") is False
                and refused.data["errors"] == [])

    # --- function breakpoints. The script is a list of whole sets: the ones without `at`
    #     go out before configurationDone, in order, and each is recorded with its answer;
    #     one with `at` goes out at that marker's n-th breakpoint stop, after the record
    #     and before the resume. The marker need not be a declared breakpoint: the stop a
    #     function breakpoint produces is on a line the scenario set nothing on, and the
    #     silent failure would be a set that never went out because the harness only
    #     counted hits on declared lines -- the arms would then agree about a run under
    #     the wrong breakpoints.
    script = [
        {"breakpoints": [{"name": "F1"}, {"name": "F6(int)", "condition": "i==5"}]},
        {"breakpoints": [{"name": "F1"}, {"name": "F6(int)", "condition": "i>10"}]},
        {"at": "INSIDE", "hit": 1, "breakpoints": [{"name": "F1"}, {"name": "missing.F4"}]},
    ]
    run = _run_fake_scenario([[frame_at(10)], [frame_at(20)], [frame_at(20)], [frame_at(30)]],
                             ends=True, stops="until_exit", function_sets=script)
    stops = run.data["stops"]
    sent = [(i, a) for i, (c, a) in enumerate(LAST_CLIENT.requests) if c == "setFunctionBreakpoints"]
    order = [c for c, _ in LAST_CLIENT.requests]
    ok &= check("every pre-launch set is sent, in order, after the line breakpoints and "
                "before configurationDone",
                len(sent) == 3 and [a["breakpoints"][1]["condition"] for _, a in sent[:2]] == ["i==5", "i>10"]
                and order.index("setBreakpoints") < sent[0][0] < sent[1][0] < order.index("configurationDone"))
    initial = run.data.get("function_breakpoints") or []
    ok &= check("and each is recorded with its request and its answer",
                len(initial) == 2 and initial[1]["request"]["breakpoints"][1] == {"name": "F6(int)", "condition": "i>10"}
                and initial[1]["breakpoints"] == [{"verified": True, "line": 20, "message": None}] * 2)
    ok &= check("a condition is sent only when the scenario gives one",
                "condition" not in sent[0][1]["breakpoints"][0])
    ok &= check("a set anchored at a marker's hit goes out at that stop, on an undeclared line",
                "function_breakpoints" in stops[1] and "function_breakpoints" not in stops[2]
                and "function_breakpoints" not in stops[0]
                and stops[1]["function_breakpoints"][0]["request"]["breakpoints"][1]["name"] == "missing.F4")
    continues = [i for i, c in enumerate(order) if c == "continue"]
    ok &= check("after its record and before the resume it governs",
                continues[0] < sent[2][0] < continues[1])
    ok &= check("an unverified name records the adapter's message, not a failure of the run",
                stops[1]["function_breakpoints"][0]["breakpoints"][1] == {"verified": False, "line": None, "message": "no function 'missing.F4'"}
                and run.data["errors"] == [])
    a = {"function_breakpoints": [dict(initial[0])]}
    b = {"function_breakpoints": [dict(initial[0], breakpoints=[
        dict(initial[0]["breakpoints"][0]), dict(initial[0]["breakpoints"][1], verified=False)])]}
    found = diffing.diff(normalize.normalize(a), normalize.normalize(b))
    ok &= check("an arm that fails to bind a name is one divergence at that entry's path",
                [f["path"] for f in found] == [".function_breakpoints[0].breakpoints[1].verified"])

    # --- the thread list. Recorded at a stop only where the scenario asks, as the count,
    #     the names in the adapter's order, and the name of the thread the stop was
    #     reported on -- `None` when that thread is not listed, which is the failure the
    #     upstream test is about. Ids are volatile and are not part of the record.
    run = _run_fake_scenario([[frame_at(10)]], threads=True)
    listed = run.data["stops"][0].get("threads")
    ok &= check("with the knob, a stop records the thread list without ids",
                listed == {"count": 2, "stopped": "Main Thread", "names": ["Main Thread", "worker-named"]})
    ok &= check("without it, nothing is asked",
                "threads" not in _run_fake_scenario([[frame_at(10)]]).data["stops"][0]
                and not any(c == "threads" for c, _ in LAST_CLIENT.requests))
    empty = _run_fake_scenario([{"frames": [frame_at(10)], "threads": []}], threads=True)
    ok &= check("a list without the stopping thread records it as missing, not as a crash",
                empty.data["stops"][0]["threads"] == {"count": 0, "stopped": None, "names": []}
                and empty.data["errors"] == [])
    a = {"stops": [{"marker": "x", "threads": listed}]}
    b = {"stops": [{"marker": "x", "threads": dict(listed, names=["<No name>", "worker-named"], stopped="<No name>")}]}
    found = diffing.diff(normalize.normalize(a), normalize.normalize(b))
    ok &= check("a differently named thread is reported at its name and at the stopped thread",
                sorted(f["path"] for f in found) == [".stops[0].threads.names[0]", ".stops[0].threads.stopped"])

    # --- conditional line breakpoints and mid-run re-sends. A `condition` on a declared
    #     breakpoint goes out in the initial setBreakpoints and only there; a
    #     `breakpoint_changes` entry re-sends the document's whole set at its marker's
    #     hit, after the record and before the resume; a `breakpoint` event with a message
    #     (a condition the adapter could not evaluate) is recorded at the next stop, and
    #     resolution events without one are not.
    failing = {"frames": [frame_at(20)], "breakpoint_events": [
        {"id": 2, "verified": True, "line": 20, "message": "The condition for a breakpoint failed to execute."},
        {"id": 3, "verified": True, "line": 30}]}
    run = _run_fake_scenario([[frame_at(10)], failing], ends=True, stops="until_exit", condition="i == 5",
                             changes=[{"at": "BREAK1", "hit": 1, "breakpoints": [
                                 {"line": 20, "marker": "INSIDE", "condition": "i"}, {"line": 30, "marker": "AFTER"}]}])
    sent = [(i, a) for i, (c, a) in enumerate(LAST_CLIENT.requests) if c == "setBreakpoints"]
    order = [c for c, _ in LAST_CLIENT.requests]
    ok &= check("a condition goes out in the initial setBreakpoints, and only where given",
                len(sent) == 2 and sent[0][1]["breakpoints"] == [{"line": 10, "condition": "i == 5"}]
                and sent[0][0] < order.index("configurationDone"))
    stops = run.data["stops"]
    ok &= check("a re-send replaces the set at its hit, after the record and before the resume",
                sent[1][1]["breakpoints"] == [{"line": 20, "condition": "i"}, {"line": 30}]
                and [i for i, c in enumerate(order) if c == "continue"][0] > sent[1][0]
                and stops[0]["breakpoints_set"][0]["breakpoints"] == [
                    {"verified": True, "line": 20, "message": None}, {"verified": True, "line": 30, "message": None}]
                and "breakpoints_set" not in stops[1])
    ok &= check("a breakpoint event with a message is recorded at the next stop, one without is not",
                stops[1].get("breakpoint_messages") == [
                    {"reason": "changed", "verified": True, "line": 20, "message": "The condition for a breakpoint failed to execute."}]
                and "breakpoint_messages" not in stops[0] and run.data["errors"] == [])
    a = {"stops": [{"marker": "x", "breakpoint_messages": stops[1]["breakpoint_messages"]}]}
    b = {"stops": [{"marker": "x"}]}
    found = diffing.diff(normalize.normalize(a), normalize.normalize(b))
    ok &= check("an arm that stops silently where another reports a failed condition is one divergence",
                [f["path"] for f in found] == [".stops[0].breakpoint_messages"])

    # --- breakpoints set into the running process: after configurationDone and the
    #     launch, with nothing stopped, the document's set and the function set go out
    #     and are recorded under `while_running`; the stop that follows is an ordinary
    #     stop.
    run = _run_fake_scenario([[frame_at(20)]], while_running={
        "after_ms": 0, "breakpoints": [{"line": 20, "marker": "INSIDE"}],
        "function_breakpoints": [{"name": "testfunc"}]})
    order = [c for c, _ in LAST_CLIENT.requests]
    sets = [i for i, c in enumerate(order) if c in ("setBreakpoints", "setFunctionBreakpoints")]
    running = run.data.get("while_running") or {}
    ok &= check("a while-running set goes out after the launch and before any stop is waited for",
                len(sets) == 3 and sets[1] > order.index("configurationDone")
                and sets[2] < order.index("stackTrace"))
    ok &= check("and is recorded with both answers",
                running.get("breakpoints", {}).get("breakpoints") == [{"verified": True, "line": 20, "message": None}]
                and running.get("function_breakpoints", {}).get("breakpoints") == [{"verified": True, "line": 20, "message": None}]
                and run.data["stops"][0]["marker"] == "INSIDE" and run.data["errors"] == [])

    # --- attach. The harness starts the program itself and sends `attach` with its pid
    #     where a launch would go; everything after is the same run, and whether the
    #     adapter took the process is recorded.
    run = _run_fake_scenario([[frame_at(10)]], attach=True)
    order = [c for c, _ in LAST_CLIENT.requests]
    ok &= check("an attach scenario starts the program and attaches by its pid instead of launching",
                run.spawned == [("prog.dll", ".", [])] and "launch" not in order
                and order.index("attach") < order.index("setBreakpoints") < order.index("configurationDone")
                and LAST_CLIENT.requests[order.index("attach")][1] == {"processId": 4242})
    ok &= check("and records the attach answer next to an ordinary stop",
                run.data.get("attach") == {"success": True} and run.data["stops"][0]["marker"] == "BREAK1")
    ok &= check("a launch scenario starts nothing itself",
                _run_fake_scenario([[frame_at(10)]]).spawned == [])

    # --- hit counts and logpoints. `hitCondition` and `logMessage` go out under their DAP
    #     names, only where given; a function breakpoint's `hitCondition` likewise. A
    #     scenario that sends a logpoint records the debugger's console lines once the
    #     run is over -- `console` and uncategorised, never the program's stdout/stderr --
    #     and a scenario that sends none records no `console` at all.
    outputs = [
        {"category": "stdout", "output": "program text\n"},
        {"category": "console", "output": "i=2\n", "line": 10,
         "source": {"name": "Program.cs", "path": "Program.cs"}},
        {"output": "no category\n"},
        {"category": "stderr", "output": "oops\n"},
    ]
    run = _run_fake_scenario([[frame_at(10)]], ends=True, fields={"hitCondition": "% 2", "logMessage": "i={i}"},
                             function_sets=[{"breakpoints": [{"name": "F1", "hitCondition": "3"}, {"name": "F2"}]}],
                             outputs=outputs)
    sent = [a for c, a in LAST_CLIENT.requests if c == "setBreakpoints"]
    functions = [a for c, a in LAST_CLIENT.requests if c == "setFunctionBreakpoints"]
    ok &= check("hitCondition and logMessage go out under their DAP names",
                sent[0]["breakpoints"] == [{"line": 10, "hitCondition": "% 2", "logMessage": "i={i}"}])
    ok &= check("a function breakpoint's hitCondition goes out, and only where given",
                functions[0]["breakpoints"] == [{"name": "F1", "hitCondition": "3"}, {"name": "F2"}])
    ok &= check("a logpoint scenario records the console lines, not the program's output",
                run.data.get("console") == [
                    {"output": "i=2\n", "source": "Program.cs", "line": 10},
                    {"output": "no category\n"}])
    run = _run_fake_scenario([[frame_at(10)]], ends=True, outputs=outputs)
    ok &= check("a scenario without a logpoint records no console",
                "console" not in run.data
                and [a for c, a in LAST_CLIENT.requests if c == "setBreakpoints"][0]["breakpoints"] == [{"line": 10}])
    run = _run_fake_scenario([[frame_at(10)]], ends=True, outputs=outputs, changes=[
        {"at": "BREAK1", "breakpoints": [{"line": 20, "marker": "INSIDE", "logMessage": "late"}]}])
    ok &= check("a logpoint sent only in a mid-run re-send still records the console",
                len(run.data.get("console") or []) == 2)
    a = {"console": [{"output": "i=2\n", "source": "Program.cs", "line": 10}], "stops": []}
    b = {"console": [], "stops": [{"marker": "BREAK1"}]}
    found = diffing.diff(normalize.normalize(a), normalize.normalize(b))
    ok &= check("an arm that stops where another logs diverges at both the console and the stops",
                any(f["path"].startswith(".console") for f in found)
                and any(f["path"].startswith(".stops") for f in found))

    # --- an evaluate answer's `presentationHint` is recorded and diffed (2026-10-26): it is
    #     how DAP says an evaluation threw (`failedEvaluation`) or is an offer (`lazy`), and
    #     neither is in `result`. An adapter that sends none records none, and that is a
    #     divergence, not an agreement about nothing.
    hinted = _run_fake_scenario(
        [{"frames": [frame_at(10)], "values": {"boom": "'boom' threw", "x": "1"},
          "hints": {"boom": {"attributes": ["readOnly", "failedEvaluation"]}, "x": {}}}],
        ends=True, fields={"evaluate": ["boom", "x"]})
    asked = hinted.data["stops"][0]["evaluate"]
    ok &= check("a presentationHint is recorded, its attributes in a stable order",
                asked["boom"].get("presentationHint") == {"attributes": ["failedEvaluation", "readOnly"]})
    ok &= check("an empty or absent hint is recorded as none, and normalised away",
                asked["x"].get("presentationHint") is None
                and "presentationHint" not in normalize.normalize(asked["x"]))
    thrown = clone(lambda d: d["stops"][0]["evaluate"]["ratio"].__setitem__(
        "presentationHint", {"attributes": ["failedEvaluation"]}))
    found = diffing.diff(normalize.normalize(CAPTURE), normalize.normalize(thrown))
    ok &= check("an arm that marks a throw against one that sends no hint is caught, once, at the hint",
                [f["path"] for f in found] == [".stops[0].evaluate.ratio.presentationHint"])
    lazy = clone(lambda d: d["stops"][0]["evaluate"]["ratio"].__setitem__(
        "presentationHint", {"lazy": True}))
    found = diffing.diff(normalize.normalize(thrown), normalize.normalize(lazy))
    ok &= check("a throw against an offer is caught at the hint",
                [f["path"] for f in found] == [".stops[0].evaluate.ratio.presentationHint.attributes",
                                               ".stops[0].evaluate.ratio.presentationHint.lazy"])

    def hint_diff(left, right):
        a = clone(lambda d: d["stops"][0]["evaluate"]["ratio"].__setitem__("presentationHint", left))
        b = clone(lambda d: d["stops"][0]["evaluate"]["ratio"].__setitem__("presentationHint", right))
        return diffing.diff(normalize.normalize(a), normalize.normalize(b))
    ok &= check("an empty member of a hint (sharpdbg's customUIVisualizers: []) is no answer",
                hint_diff({"attributes": ["failedEvaluation"], "customUIVisualizers": []},
                          {"attributes": ["failedEvaluation"]}) == []
                and hint_diff({"customUIVisualizers": []}, None) == [])
    ok &= check("but a hint member with content is still compared",
                len(hint_diff({"customUIVisualizers": [{"id": 1}]}, None)) == 1
                and len(hint_diff({"attributes": ["failedEvaluation"], "customUIVisualizers": []}, None)) == 1)

    print("\nRESULT:", "all negative controls pass" if ok else "SOME CONTROLS FAILED")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
