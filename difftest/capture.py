"""Drive one adapter through one scenario and record what it said.

A capture is the unit the harness diffs. It has to be complete enough to catch a wrong
value and stable enough that two correct debuggers produce byte-identical output after
normalisation — anything volatile (handles, ids, absolute paths) is stripped in
normalize.py rather than here, so a capture stays a faithful record of the exchange.
"""

from __future__ import annotations

import os
from typing import Any

from .dapclient import DapClient, DapError

# Guard rails so one pathological node cannot produce an unbounded capture. Collection
# paging is its own scenario (ROADMAP 6.2); here we just record that we stopped.
MAX_CHILDREN = 50
DEFAULT_DEPTH = 3

# A debugger that keeps announcing stops it cannot produce a stack for is broken, not
# noisy; stop waiting rather than spin.
MAX_STOPS_WITHOUT_STACK = 5


class Capture:
    def __init__(self, scenario: str, adapter: str, target: str):
        self.data: dict[str, Any] = {
            "scenario": scenario,
            "adapter": adapter,
            "target": target,
            "stops": [],
            "stops_without_stack": 0,
            "errors": [],
        }

    def error(self, where: str, exc: Exception) -> None:
        self.data["errors"].append({"where": where, "error": f"{type(exc).__name__}: {exc}"})


def _variables(client: DapClient, reference: int, depth: int) -> list[dict]:
    """Expand a variables reference into a plain tree."""
    if reference <= 0 or depth <= 0:
        return []
    try:
        response = client.request("variables", {"variablesReference": reference})
    except DapError as exc:
        return [{"name": "<error>", "value": str(exc)}]

    out = []
    children = client.body(response).get("variables", []) or []
    truncated = len(children) > MAX_CHILDREN
    for child in children[:MAX_CHILDREN]:
        node = {
            "name": child.get("name"),
            "value": child.get("value"),
            "type": child.get("type"),
            "namedVariables": child.get("namedVariables"),
            "indexedVariables": child.get("indexedVariables"),
        }
        nested = child.get("variablesReference", 0) or 0
        if nested > 0 and depth > 1:
            node["children"] = _variables(client, nested, depth - 1)
        out.append(node)
    if truncated:
        out.append({"name": "<truncated>", "value": f"{len(children)} children"})
    return out


def _marker_at(scenario: dict, line: int | None) -> str | None:
    """Which declared breakpoint this stop is sitting on, by line."""
    for breakpoint in scenario.get("breakpoints", []):
        if line is not None and breakpoint.get("line") == line:
            return breakpoint.get("marker") or f"line {line}"
    return None


def _expressions_for(scenario: dict, line: int | None) -> list[str]:
    """The expressions to evaluate at this stop.

    A scenario's top-level `evaluate` list is asked at every stop, which is right when one
    set of expressions is meaningful throughout. It is wrong for a ported netcoredbg test:
    those declare a dozen breakpoints and a different set of assertions at each, against
    locals that are not in scope anywhere else. Asking all of them everywhere would produce
    a wall of "does not exist in the current context" that both arms agree on — green, and
    meaningless. So a breakpoint may carry its own `evaluate` list, asked only where it
    stops.
    """
    out = list(scenario.get("evaluate", []) or [])
    for breakpoint in scenario.get("breakpoints", []):
        if line is not None and breakpoint.get("line") == line:
            out += breakpoint.get("evaluate", []) or []
            break
    return out


def run_scenario(adapter, scenario: dict, program: str, cwd: str) -> Capture:
    """Launch `program` under `adapter`, hit the scenario's breakpoints, record everything."""
    capture = Capture(scenario["name"], adapter.name, scenario.get("target", ""))
    log: list = []
    client = DapClient(adapter.argv(), cwd=cwd, log=log)

    try:
        client.request("initialize", adapter.initialize_args(), timeout=30)

        # launch is answered only after configurationDone, so it cannot be awaited inline.
        launch = client.request_async("launch", adapter.launch_args(program, cwd, scenario))
        client.wait_event("initialized", timeout=30)

        source_path = os.path.join(cwd, scenario["source"])
        lines = [bp["line"] for bp in scenario["breakpoints"]]
        verified = client.request(
            "setBreakpoints",
            {
                "source": {"name": os.path.basename(source_path), "path": source_path},
                "breakpoints": [{"line": n} for n in lines],
                "lines": lines,
            },
        )
        capture.data["breakpoints"] = [
            {
                "verified": bp.get("verified"),
                "line": bp.get("line"),
                "message": bp.get("message"),
            }
            for bp in client.body(verified).get("breakpoints", [])
        ]

        client.request("configurationDone")
        client.await_response(launch, "launch", timeout=60)

        # A breakpoint inside a loop or an iterator is hit more than once, so the number of
        # stops to capture is its own knob. Each hit is captured separately, which is what
        # makes state carried across iterations diffable.
        expected_stops = scenario.get("stops", len(scenario["breakpoints"]))
        captured = 0
        while captured < expected_stops:
            stopped = client.wait_event("stopped", timeout=60)
            record = _capture_stop(client, stopped, scenario)
            thread_id = stopped.get("body", {}).get("threadId", 1)

            if not record["frames"]:
                # A `stopped` whose stackTrace comes back empty is not a stop: there is no
                # frame, so no scope, no variable and no expression can be captured at it.
                # Counting it as one shifts every later stop by one position, and since
                # `stops` are diffed positionally that turns a single stray event into a
                # divergence at nearly every path below it -- the same cascade the differ
                # already had to be taught to avoid one level down (see _diff_named_list).
                # sharpdbg emits one intermittently during nc-evaluate, which is what made
                # this visible. So skip it and record that it happened: the count is part
                # of the capture, so an arm that emits one still diverges from an arm that
                # does not -- exactly once, where it can be judged.
                capture.data["stops_without_stack"] += 1
                if capture.data["stops_without_stack"] > MAX_STOPS_WITHOUT_STACK:
                    raise RuntimeError(
                        f"{capture.data['stops_without_stack']} stopped events with no stack; "
                        "giving up rather than looping"
                    )
                client.request("continue", {"threadId": thread_id}, required=False)
                continue

            capture.data["stops"].append(record)
            captured += 1
            client.request("continue", {"threadId": thread_id}, required=False)

        try:
            client.wait_event("terminated", timeout=30)
        except DapError:
            pass  # some adapters only emit exited; not worth failing a capture over
    except Exception as exc:
        capture.error("run", exc)
    finally:
        client.close()

    capture.data["log_tail"] = [
        entry for kind, entry in log if kind in ("stderr", "reader-error")
    ][-20:]
    return capture


def _capture_stop(client: DapClient, stopped: dict, scenario: dict) -> dict:
    body = client.body(stopped)
    thread_id = body.get("threadId", 1)
    record: dict[str, Any] = {
        "reason": body.get("reason"),
        "marker": None,
        "frames": [],
        "scopes": [],
        "evaluate": {},
    }

    frames = []
    try:
        response = client.request("stackTrace", {"threadId": thread_id, "levels": 20})
        frames = client.body(response).get("stackFrames", []) or []
    except DapError as exc:
        record["frames"] = [{"name": "<error>", "line": str(exc)}]
        return record

    record["frames"] = [
        {
            "name": f.get("name"),
            "line": f.get("line"),
            "column": f.get("column"),
            "source": (f.get("source") or {}).get("name"),
        }
        for f in frames
    ]
    if not frames:
        return record

    record["marker"] = _marker_at(scenario, frames[0].get("line"))
    frame_id = frames[0].get("id")
    depth = scenario.get("variables_depth", DEFAULT_DEPTH)
    try:
        scopes = client.body(client.request("scopes", {"frameId": frame_id})).get("scopes", [])
    except DapError as exc:
        scopes = []
        record["scopes"] = [{"name": "<error>", "variables": str(exc)}]

    for scope in scopes:
        record["scopes"].append(
            {
                "name": scope.get("name"),
                "expensive": scope.get("expensive"),
                "variables": _variables(client, scope.get("variablesReference", 0), depth),
            }
        )

    for expression in _expressions_for(scenario, frames[0].get("line")):
        try:
            response = client.request(
                "evaluate",
                {"expression": expression, "frameId": frame_id, "context": "watch"},
                required=False,
            )
            evaluated = client.body(response)
            record["evaluate"][expression] = {
                "success": response.get("success"),
                "result": evaluated.get("result"),
                "type": evaluated.get("type"),
                "message": response.get("message"),
            }
        except DapError as exc:
            record["evaluate"][expression] = {"success": False, "message": str(exc)}

    return record
