"""Drive one adapter through one scenario and record what it said.

A capture is the unit the harness diffs. It has to be complete enough to catch a wrong
value and stable enough that two correct debuggers produce byte-identical output after
normalisation — anything volatile (handles, ids, absolute paths) is stripped in
normalize.py rather than here, so a capture stays a faithful record of the exchange.
"""

from __future__ import annotations

import os
import subprocess
import sys
import time
from typing import Any

from .dapclient import DapClient, DapError, DapExited

# Guard rails so one pathological node cannot produce an unbounded capture. Collection
# paging is its own scenario (ROADMAP 6.2); here we just record that we stopped.
MAX_CHILDREN = 50
DEFAULT_DEPTH = 3

# A debugger that keeps announcing stops it cannot produce a stack for is broken, not
# noisy; stop waiting rather than spin.
MAX_STOPS_WITHOUT_STACK = 5

# A scenario whose `stops` is this string is run until the program ends and every stop on
# the way is captured, rather than for a declared number of stops. That is the shape of a
# test about exception filters: how many stops there are *is the answer* -- an arm that
# breaks on a first-chance exception it should have let pass produces one more, an arm
# that misses a user-unhandled one produces one fewer -- so a budget fixed in advance
# would either hang on the short arm or truncate the long one. The cap below is the guard
# against an adapter that stops on every instruction; it is an error when reached, never a
# quiet truncation.
UNTIL_EXIT = "until_exit"
MAX_STOPS = 200

# The fields of an `exceptionInfo` response's `details` that are kept, at every level of
# `innerException`. `stackTrace` is not: it is a rendered text with line numbers and
# addresses that the frames record already covers structurally.
EXCEPTION_DETAIL_KEYS = ("fullTypeName", "typeName", "message", "evaluateName")

# The events that say the program is over. Every wait for a `stopped` also listens for
# these, because once one has arrived no stop can follow it: an arm that runs to completion
# instead of stopping is a finding to record, not a timeout to sit through. Which of the two
# an adapter sends first is its own business and is deliberately not recorded.
PROGRAM_ENDED = ("terminated", "exited")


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
        # Set once the adapter has said the program is over. Not part of the capture: what
        # the capture records is whether that happened *before* a stop it was still owed.
        self.ended = False

    def error(self, where: str, exc: Exception) -> None:
        self.data["errors"].append({"where": where, "error": f"{type(exc).__name__}: {exc}"})


def _variables(client: DapClient, reference: int, depth: int) -> list[dict]:
    """Expand a variables reference into a plain tree."""
    if reference <= 0 or depth <= 0:
        return []
    try:
        response = client.request("variables", {"variablesReference": reference})
    except DapExited:
        raise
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


def _presentation_hint(hint: Any) -> dict | None:
    """An `evaluate` answer's `presentationHint`, as recorded: what the adapter sent, with
    `attributes` sorted (a set in the specification, so its order is no answer) and an
    empty hint dropped. Absent is recorded as absent, which `normalize` drops: an adapter
    that sends no hint at all (netcoredbg) differs from one that sends one, and that is the
    point. Since 2026-10-26, by the user's decision: the hint is how DAP says an evaluation
    *threw* (`attributes: ["failedEvaluation"]`, vsdbg's and sharpdbg's answer) rather than
    produced a value, and how an onRequest offer says it is one (`lazy`), and neither is
    visible in `result` alone.
    """
    if not isinstance(hint, dict) or not hint:
        return None
    out = dict(hint)
    if isinstance(out.get("attributes"), list):
        out["attributes"] = sorted(out["attributes"], key=str)
    return out


def _evaluated(client: DapClient, response: dict) -> dict:
    """One `evaluate` answer, as a stop and a landing record it."""
    evaluated = client.body(response)
    return {
        "success": response.get("success"),
        "result": evaluated.get("result"),
        "type": evaluated.get("type"),
        "presentationHint": _presentation_hint(evaluated.get("presentationHint")),
        "message": response.get("message"),
    }


def _marker_at(scenario: dict, line: int | None, source: str | None = None) -> str | None:
    """Which named line in the source this stop is sitting on.

    Every `// BREAK: name` in the program is consulted, not just the ones the scenario set
    a breakpoint on, because a *step* lands wherever the debugger decides to land and the
    interesting question is whether the two arms decided the same thing. Naming that line
    is what makes the answer durable: `landed on step_func1` survives an edit to the
    program, `landed on line 372` does not.

    The line is only a name inside the scenario's own source file. A frame that names
    another file at the same line number -- sharpdbg attributes decompiled CoreLib lines
    to runtime frames, and on macOS its `nc-nojmcasyncstepping` step 1 sat at
    `AsyncTaskMethodBuilder.cs:31` -- is not on the marker, and calling it one made a
    landing in the runtime read as a landing on `test_attr_func2`. `source` is the
    capture's name for the frame's file (`_relative_source`): compared whole when it is
    a project-relative path, so a second `folder/Program.cs` is not the first one, and
    by file name when the adapter gave only a name. A frame with no source keeps the
    line-only match: an adapter that gives none gives line 0 with it.
    """
    if line is None:
        return None
    own = scenario.get("source")
    if source and own:
        own = own.replace("\\", "/")
        same = (source == own if "/" in source
                else os.path.basename(source) == os.path.basename(own))
        if not same:
            return None
    for name, at in (scenario.get("markers") or {}).items():
        if at == line:
            return name
    for breakpoint in scenario.get("breakpoints", []):
        if breakpoint.get("line") == line:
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


def _filter_changes_for(scenario: dict, line: int | None, hit: int) -> list[dict]:
    """The exception-filter changes to apply at this stop, if it is the `hit`-th
    breakpoint stop on `line`.

    A breakpoint may carry `exception_breakpoints`, a list of filter sets, each applied
    after the stop is captured and before the run continues, so the code from here to the
    next stop runs under it. An entry with `hit` applies at that hit only -- netcoredbg's
    exception tests loop over the same lines with a different filter set each time round,
    and the hit ordinal is what tells the rounds apart; one without applies every time.
    """
    out = []
    for breakpoint in scenario.get("breakpoints", []):
        if line is None or breakpoint.get("line") != line:
            continue
        for change in breakpoint.get("exception_breakpoints", []) or []:
            if change.get("hit") in (None, hit):
                out.append(change)
        break
    return out


def _exception_details(details: Any) -> Any:
    """An `exceptionInfo` `details` object cut down to the fields worth diffing."""
    if not isinstance(details, dict):
        return details
    out = {key: details.get(key) for key in EXCEPTION_DETAIL_KEYS if key in details}
    inner = details.get("innerException")
    if isinstance(inner, list):
        out["innerException"] = [_exception_details(item) for item in inner]
    return out


def _exception_info(client: DapClient, thread_id: int) -> dict:
    """What the adapter says about the exception it stopped on.

    Recorded at every stop whose reason is `exception`, because the stop alone says
    almost nothing: the same `stopped` event covers a first-chance break the user asked
    for, an exception nothing in user code handles, and one the process is about to die
    of, and `breakMode` is where the adapter says which. An adapter that does not
    implement the request records the refusal, which is an answer too.
    """
    try:
        response = client.request("exceptionInfo", {"threadId": thread_id}, required=False)
    except DapExited:
        raise
    except DapError as exc:
        return {"success": False, "message": str(exc)}
    body = client.body(response)
    out: dict[str, Any] = {"success": response.get("success")}
    if not response.get("success", True):
        out["message"] = response.get("message")
    for key in ("exceptionId", "description", "breakMode"):
        if key in body:
            out[key] = body.get(key)
    if "details" in body:
        out["details"] = _exception_details(body.get("details"))
    return out


# The optional fields of a `SourceBreakpoint` a scenario may give, sent under their DAP
# names. `hitCondition` gates a stop on how many times the line was reached; `logMessage`
# turns the breakpoint into a logpoint, which writes a line to the console and does not
# stop. Neither oracle writes a logpoint (both stop instead), and netcoredbg ignores a hit
# condition, so a scenario that sends them diffs a feature against its absence -- which is
# the finding, not noise.
BREAKPOINT_FIELDS = ("condition", "hitCondition", "logMessage")


def _breakpoint_request(breakpoints: list[dict]) -> list[dict]:
    """The `breakpoints` array of a `setBreakpoints`: a line each, and a `condition`,
    `hitCondition` or `logMessage` only where the scenario gives one, so a capture taken
    before those existed is unchanged and an adapter's handling of an absent field is not
    confused with its handling of an empty one."""
    out = []
    for bp in breakpoints:
        item: dict[str, Any] = {"line": bp["line"]}
        for key in BREAKPOINT_FIELDS:
            if bp.get(key) is not None:
                item[key] = bp[key]
        out.append(item)
    return out


def _logs_anything(scenario: dict) -> bool:
    """Whether any breakpoint the scenario ever sends is a logpoint: the initial set, a
    mid-run re-send, or a set sent into the running process."""
    declared = list(scenario.get("breakpoints", []) or [])
    for change in scenario.get("breakpoint_changes", []) or []:
        declared += change.get("breakpoints", []) or []
    declared += (scenario.get("while_running") or {}).get("breakpoints") or []
    return any(bp.get("logMessage") is not None for bp in declared)


def _console_output(client: DapClient, cwd: str | None) -> list[dict]:
    """The `output` events a debugger wrote in its own voice, in arrival order.

    That is the `console` category, and an event with no category, which the
    specification says a client treats as `console`. The program's own `stdout` and
    `stderr` are not recorded: their interleaving with the debugger's lines is the
    scheduler's, not the adapter's. A logpoint's line carries where it was written from
    when the adapter says, and that is kept, named the way a frame's source is.
    """
    out = []
    for event in client.take_events("output"):
        body = event.get("body") or {}
        if body.get("category", "console") != "console":
            continue
        line: dict[str, Any] = {"output": body.get("output")}
        if body.get("source"):
            line["source"] = _relative_source(body["source"], cwd)
        if body.get("line") is not None:
            line["line"] = body.get("line")
        out.append(line)
    return out


def _breakpoint_answers(client: DapClient, response: dict) -> list[dict]:
    return [
        {"verified": bp.get("verified"), "line": bp.get("line"), "message": bp.get("message")}
        for bp in client.body(response).get("breakpoints", [])
    ]


def _set_breakpoints(client: DapClient, source_path: str, breakpoints: list[dict],
                     required: bool = True) -> tuple[dict, dict]:
    """Send one `setBreakpoints` for the document; returns the response and its record."""
    request = _breakpoint_request(breakpoints)
    arguments = {
        "source": {"name": os.path.basename(source_path), "path": source_path},
        "breakpoints": request,
        "lines": [bp["line"] for bp in request],
    }
    response = client.request("setBreakpoints", arguments, required=required)
    record: dict[str, Any] = {"request": request, "success": response.get("success")}
    if not response.get("success", True):
        record["message"] = response.get("message")
    record["breakpoints"] = _breakpoint_answers(client, response)
    return response, record


def _spelling(path: Any) -> str | None:
    """A breakpoint's `path`, as this platform sends it.

    A string is sent as written. A dict picks by `sys.platform` (`win32`, `darwin`,
    `linux`), falling back to `default`: netcoredbg's own resolve test spells a path
    `PROGRAM.CS` on Windows and `Program.cs` elsewhere, because the file system's case
    rule is part of what it is testing.
    """
    if isinstance(path, dict):
        return path.get(sys.platform, path.get("default"))
    return path


def _documents(cwd: str, scenario: dict, breakpoints: list[dict]) -> list[tuple[str | None, str, list[dict]]]:
    """Group a set's breakpoints by the document they are sent for.

    A `setBreakpoints` is per document, so entries with a `path` go out in their own
    request. The scenario's `source` is the first document, sent as the absolute path of
    the built program's file. A `path` is a *spelling* the scenario chose --
    `../Program.cs`, `Dir/folder/../Program.cs`, `wrong_folder/Program.cs` -- and is sent
    exactly as written, relative and unnormalised, because how the adapter resolves that
    spelling against the documents it knows is what the entry asks. Not joined to
    anything: netcoredbg refuses an absolute path it does not know outright and applies
    its tail-matching rule to relative spellings only, which is the rule upstream tests
    by sending them bare from the suite root, where the project directory is a child;
    `corpus/ported/<Test>/` keeps that layout so the spellings keep their meaning.
    Documents keep first-appearance order; the default one always goes first so a
    capture without paths is unchanged.
    """
    default = os.path.join(cwd, scenario["source"])
    groups: dict[str | None, list[dict]] = {None: []}
    for bp in breakpoints:
        groups.setdefault(_spelling(bp.get("path")), []).append(bp)
    return [(spelling, default if spelling is None else spelling, entries)
            for spelling, entries in groups.items()]


def _set_documents(client: DapClient, cwd: str, scenario: dict, breakpoints: list[dict],
                   required: bool = True) -> dict:
    """Send the set as one `setBreakpoints` per document and record them as one.

    The record keeps the shape a single document has always had -- `request`, `success`,
    `breakpoints` -- with the documents' answers concatenated in document order, so a
    scenario with one document fingerprints exactly as before. An answer for a `path`
    entry carries the `path` it was asked under and the `source` the adapter says it
    bound to (relative to the project when it is under it, else the file's name), which
    is the resolve question itself.
    """
    record: dict[str, Any] = {"request": [], "success": True, "breakpoints": []}
    for spelling, source_path, entries in _documents(cwd, scenario, breakpoints):
        try:
            response, one = _set_breakpoints(client, source_path, entries, required=required)
        except DapExited:
            raise
        except DapError as exc:
            one = {"request": _breakpoint_request(entries), "success": False, "message": str(exc),
                   "breakpoints": []}
            response = {}
        answers = one["breakpoints"]
        if spelling is not None:
            # Copies: the request items are the dicts that went over the wire.
            one["request"] = [dict(item, path=spelling) for item in one["request"]]
            raw = client.body(response).get("breakpoints", []) if response else []
            for answer, bp in zip(answers, raw):
                answer["path"] = spelling
                answer["source"] = _relative_source(bp.get("source") or {}, cwd)
        record["request"] += one["request"]
        record["breakpoints"] += answers
        if not one.get("success", True):
            record["success"] = False
            record.setdefault("message", one.get("message"))
    return record


def _relative_source(source: dict, cwd: str | None) -> str | None:
    """A DAP `source` as the capture names it: its path relative to the project when it
    lies under the project, else its name.

    The name alone was enough while every program was one file. netcoredbg's resolve test
    keeps a second `Program.cs` under `folder/` on purpose, so that a breakpoint bound to
    the wrong document would look right by name; the relative path is what tells them
    apart, and the normaliser leaves a bare relative path alone.
    """
    path, name = source.get("path"), source.get("name")
    if path and cwd:
        try:
            base = os.path.normcase(os.path.normpath(cwd))
            full = os.path.normcase(os.path.normpath(path))
            if full.startswith(base + os.sep):
                return os.path.normpath(path)[len(base) + 1:].replace("\\", "/")
        except (TypeError, ValueError):
            pass
    return name or (os.path.basename(path) if path else None)


def _remember_messages(scenario: dict, answers: list[dict]) -> None:
    """Keep every message a `setBreakpoints` answer gave, so `_breakpoint_messages` can
    tell a repeat of it from news. Kept on the run's own copy of the scenario."""
    known = scenario.setdefault("_known_messages", set())
    for bp in answers:
        if bp.get("message"):
            known.add(bp["message"])


def _breakpoint_changes_for(scenario: dict, marker: str | None, hit: int) -> list[dict]:
    """The `setBreakpoints` re-sends to issue at this marker's `hit`-th breakpoint stop.

    A scenario's `breakpoint_changes` is the script of them: each entry replaces the
    document's whole set (that is what the request means), at the stop named by `at`,
    narrowed by `hit` when given. netcoredbg's own breakpoint test removes one, adds two
    with conditions and then re-sends with a condition changed, all mid-run, and whether
    an adapter honours the *new* set from the next resume is the answer.
    """
    return [
        entry for entry in scenario.get("breakpoint_changes", []) or []
        if entry.get("at") == marker and entry.get("hit") in (None, hit)
    ]


def _breakpoint_messages(client: DapClient, known: set[str]) -> list[dict]:
    """`breakpoint` events carrying a message, received since the last stop.

    An adapter reports a condition it could not evaluate on the breakpoint itself, as a
    `changed` event with a `message`, and stops anyway; that message is the whole of what
    a user sees about it and is the finding. Events without a message (a pending
    breakpoint binding as a module loads) are resolution noise every adapter emits on its
    own schedule, and are not recorded; nor is an event whose message only repeats one
    the adapter already gave in a `setBreakpoints` answer (`known`), which is the same
    state announced twice -- sharpdbg re-sends every pending breakpoint's "not been
    processed" as an event before binding it, and recording that would put one
    divergence at the first stop of every scenario with a breakpoint.
    """
    out = []
    for event in client.take_events("breakpoint"):
        breakpoint = (event.get("body") or {}).get("breakpoint") or {}
        if breakpoint.get("message") and breakpoint.get("message") not in known:
            out.append({
                "reason": (event.get("body") or {}).get("reason"),
                "verified": breakpoint.get("verified"),
                "line": breakpoint.get("line"),
                "message": breakpoint.get("message"),
            })
    return out


def _threads(client: DapClient, thread_id: int) -> dict:
    """The thread list at a stop, as a client's Threads pane would show it.

    Ids are the adapter's (OS ids on every .NET adapter, and stripped by the normaliser
    as volatile), so what is diffable is the *count*, the *names*, and whether the thread
    the stop was reported on is in the list at all -- the one thing netcoredbg's own
    `VSCodeTestThreads` asserts, and a real failure mode: a client that cannot find the
    stopping thread in the list shows no stack. `stopped` is that thread's name, `None`
    when it is missing. A name is whatever the adapter chose for a thread with no managed
    name, so "Main Thread" against "<No name>" is a finding, not noise, and is recorded
    as such. The names are *sorted*, the one place this file gives up an ordering: DAP
    does not order the list, and netcoredbg's order is its OS-thread-id order, which is
    different on every run, so the adapter's order is not an answer anyone gave.
    """
    try:
        response = client.request("threads", {}, required=False)
    except DapExited:
        raise
    except DapError as exc:
        return {"success": False, "message": str(exc)}
    if not response.get("success", True):
        return {"success": False, "message": response.get("message")}
    threads = client.body(response).get("threads", []) or []
    stopped = next((t.get("name") for t in threads if t.get("id") == thread_id), None)
    return {
        "count": len(threads),
        "stopped": stopped,
        "names": sorted(str(t.get("name")) for t in threads),
    }


def _set_exception_breakpoints(client: DapClient, change: dict) -> dict:
    """Send one `setExceptionBreakpoints` and record the request next to the answer.

    The request is part of the record because the answer is only meaningful against it:
    `filters` names the adapter's own filter ids (`all`, `user-unhandled` on every .NET
    adapter), `filterOptions` adds a per-filter condition, a list of exception type names
    with `!` to negate. Both are passed through exactly as the scenario spells them.
    """
    arguments: dict[str, Any] = {"filters": list(change.get("filters", []) or [])}
    if change.get("filterOptions") is not None:
        arguments["filterOptions"] = change["filterOptions"]
    record: dict[str, Any] = {"request": arguments}
    try:
        response = client.request("setExceptionBreakpoints", arguments, required=False)
    except DapExited:
        raise
    except DapError as exc:
        record.update({"success": False, "message": str(exc)})
        return record
    record["success"] = response.get("success")
    if not response.get("success", True):
        record["message"] = response.get("message")
    breakpoints = client.body(response).get("breakpoints")
    if breakpoints is not None:
        record["breakpoints"] = [
            {"verified": bp.get("verified"), "message": bp.get("message")} for bp in breakpoints
        ]
    return record


def _function_sets_for(scenario: dict, marker: str | None, hit: int | None) -> list[dict]:
    """The `setFunctionBreakpoints` requests to send at this point in the run.

    A scenario's `function_breakpoints` is the whole script of them, in order. An entry
    without `at` is sent before `configurationDone` (asked for with `marker=None`); one
    with `at` is sent at that marker's stop, after the stop is recorded and before the
    resume, and `hit` narrows it to the n-th stop there. The anchor is a marker rather
    than a declared breakpoint because the stop a function breakpoint produces is not on
    any line the scenario set a breakpoint on: the marker is the only name it has.
    """
    out = []
    for entry in scenario.get("function_breakpoints", []) or []:
        if entry.get("at") != marker:
            continue
        if marker is not None and entry.get("hit") not in (None, hit):
            continue
        out.append(entry)
    return out


def _set_function_breakpoints(client: DapClient, entry: dict) -> dict:
    """Send one `setFunctionBreakpoints` and record the request next to the answer.

    The request is the whole set, as DAP defines it: each call replaces every function
    breakpoint the adapter has, so a name missing from a later set is a removal and a name
    repeated with a new condition is a change. `name` is passed through as spelled --
    `Method`, `Type.Method`, `Ns.Type.Method`, `Method(int)` -- because how an adapter
    reads that spelling is part of what is under test; `condition` goes only when set.
    The answer keeps what a client would show: `verified`, the `line` it bound to when
    the adapter says, and a `message` when it does not.
    """
    breakpoints = []
    for bp in entry.get("breakpoints", []) or []:
        item: dict[str, Any] = {"name": bp.get("name")}
        for key in ("condition", "hitCondition"):
            if bp.get(key) is not None:
                item[key] = bp[key]
        breakpoints.append(item)
    arguments = {"breakpoints": breakpoints}
    record: dict[str, Any] = {"request": arguments}
    try:
        response = client.request("setFunctionBreakpoints", arguments, required=False)
    except DapExited:
        raise
    except DapError as exc:
        record.update({"success": False, "message": str(exc)})
        return record
    record["success"] = response.get("success")
    if not response.get("success", True):
        record["message"] = response.get("message")
    answered = client.body(response).get("breakpoints")
    if answered is not None:
        record["breakpoints"] = [
            {"verified": bp.get("verified"), "line": bp.get("line"), "message": bp.get("message")}
            for bp in answered
        ]
    return record


def _sets_for(scenario: dict, line: int | None) -> list[dict]:
    """The set script to run at this stop, if the breakpoint carries one."""
    for breakpoint in scenario.get("breakpoints", []):
        if line is not None and breakpoint.get("line") == line:
            return list(breakpoint.get("set", []) or [])
    return []


def _resolve_container(client: DapClient, scopes: list[dict], path: str,
                       cache: dict[str, int]) -> int:
    """Walk `Scope/child/grandchild` down the variables tree to a variablesReference.

    A set script names its target by where it sits in the tree the debugger showed --
    `Locals/ttt/Static members` -- rather than by a reference number, because numbers are
    the adapter's and mean nothing across arms. The references are resolved once per stop
    and reused across steps, which is how netcoredbg's own tests drive the request.
    """
    if path in cache:
        return cache[path]
    parts = path.split("/")
    ref = next((s.get("variablesReference", 0) for s in scopes if s.get("name") == parts[0]),
               None)
    if ref is None:
        raise DapError(f"no scope named {parts[0]!r}")
    for i, part in enumerate(parts[1:], 1):
        prefix = "/".join(parts[:i + 1])
        if prefix in cache:
            ref = cache[prefix]
            continue
        response = client.request("variables", {"variablesReference": ref})
        children = client.body(response).get("variables", []) or []
        match = next((c for c in children if c.get("name") == part), None)
        if match is None:
            raise DapError(f"no variable named {part!r} under {'/'.join(parts[:i])}")
        ref = match.get("variablesReference", 0) or 0
        if ref <= 0:
            raise DapError(f"{prefix} has no children to set")
        cache[prefix] = ref
    cache[path] = ref
    return ref


def _read_back(client: DapClient, frame_id: int, scopes: list[dict], step: dict,
               cache: dict[str, int]) -> dict:
    """What the debugger shows for the target after the set -- the half of the answer the
    response cannot give, since an adapter may say success and change nothing."""
    try:
        if "expression" in step:
            response = client.request(
                "evaluate",
                {"expression": step["expression"], "frameId": frame_id, "context": "watch"},
                required=False,
            )
            body = client.body(response)
            return {"success": response.get("success"), "value": body.get("result"),
                    "type": body.get("type")}
        ref = _resolve_container(client, scopes, step.get("in", "Locals"), cache)
        children = client.body(
            client.request("variables", {"variablesReference": ref})).get("variables", []) or []
        match = next((c for c in children if c.get("name") == step.get("name")), None)
        if match is None:
            # netcoredbg accepts a set of a static member through the instance's own
            # reference and lists the static under a synthetic 'Static members' child, so
            # that is where the read-back has to look for it.
            statics = next((c for c in children if c.get("name") == "Static members"), None)
            if statics and (statics.get("variablesReference") or 0) > 0:
                nested = client.body(client.request(
                    "variables", {"variablesReference": statics["variablesReference"]}
                )).get("variables", []) or []
                match = next((c for c in nested if c.get("name") == step.get("name")), None)
        if match is None:
            return {"success": False, "message": f"{step.get('name')!r} not listed after the set"}
        return {"success": True, "value": match.get("value"), "type": match.get("type")}
    except DapExited:
        raise
    except DapError as exc:
        return {"success": False, "message": str(exc)}


def _run_sets(client: DapClient, frame_id: int, scopes: list[dict], steps: list[dict],
              out: dict) -> dict:
    """Issue a set script at a stop and record each step's response and read-back.

    Two request shapes, one record: `{"in": "Locals/obj", "name": "field", "value": "5"}`
    is a `setVariable` against the container's reference; `{"expression": "obj.field",
    "value": "5"}` is a `setExpression`. Steps run in order and are stateful -- a later
    step sees what an earlier one did -- so the script is the unit, and the record is
    keyed the way `evaluate` is, on what was asked, so a divergence names the assignment.
    netcoredbg's own suite asserts the response succeeded and then reads the variable
    back; both halves are captured, because they can disagree.
    """
    cache: dict[str, int] = {}
    for step in steps:
        value = step.get("value")
        if "expression" in step:
            key = f"{step['expression']} = {value}"
        else:
            key = f"{step.get('in', 'Locals')}:{step.get('name')} = {value}"
        base, n = key, 2
        while key in out:  # the same assignment twice is two answers, not one
            key, n = f"{base} #{n}", n + 1
        try:
            if "expression" in step:
                response = client.request(
                    "setExpression",
                    {"expression": step["expression"], "value": value, "frameId": frame_id},
                    required=False,
                )
            else:
                ref = _resolve_container(client, scopes, step.get("in", "Locals"), cache)
                response = client.request(
                    "setVariable",
                    {"variablesReference": ref, "name": step.get("name"), "value": value},
                    required=False,
                )
        except DapExited as exc:
            # The request killed the adapter. That is the finding, so the step is named
            # in the record and the script stops: every later step would only record the
            # same absence. `out` is the caller's dict so what was recorded survives.
            out[key] = {"success": False, "message": str(exc), "adapter_exited": True}
            raise
        except DapError as exc:
            out[key] = {"success": False, "message": str(exc)}
            continue
        body = client.body(response)
        out[key] = {
            "success": response.get("success"),
            "value": body.get("value"),
            "type": body.get("type"),
            "message": response.get("message"),
            "readback": _read_back(client, frame_id, scopes, step, cache),
        }
    return out


# `next` is DAP's name for step-over. The scenario spells them the way a person says them,
# because a scenario is read far more often than it is written. `continue` is not a step,
# but it belongs in the same vocabulary: netcoredbg's stepping tests resume mid-chain and
# then keep stepping, and where the resume lands is exactly as diffable as where a step
# does.
STEP_REQUESTS = {"over": "next", "in": "stepIn", "out": "stepOut", "continue": "continue"}


def _steps_for(scenario: dict, line: int | None, reason: str | None = None) -> list[str]:
    """The step script to run from this stop.

    Two ways to declare one, because the ported tests need the second. A breakpoint may
    carry its own `steps`, which is how the hand-written `stepping` scenario asks its
    questions. A scenario may instead declare `entry_steps`, run from the stop at the
    entry point: netcoredbg's stepping tests launch with `stopAtEntry` and then run one
    long linear chain that never returns to a breakpoint, so there is no breakpoint to
    hang the script on. Both produce the same landing records.
    """
    if reason == "entry" and scenario.get("entry_steps"):
        return list(scenario["entry_steps"])
    for breakpoint in scenario.get("breakpoints", []):
        if line is not None and breakpoint.get("line") == line:
            return list(breakpoint.get("steps", []) or [])
    return []


def _landing_expressions_for(scenario: dict, line: int | None, reason: str | None = None) -> list[str]:
    """The expressions to evaluate at every landing of the step script run from this stop.

    Opt-in, and separate from `evaluate`, for two reasons. A breakpoint's `evaluate` list
    is written against that stop's scope, and a step-in lands in another method where its
    locals do not exist: asking it at every landing would be the wall of agreeing "does
    not exist in the current context" that `_expressions_for` exists to avoid. And a
    scenario that does not ask gets a landing record byte-identical to what it was before
    the knob existed, so no archive moves under a scenario that did not change. The shape
    mirrors `evaluate`: a scenario's top-level `landing_evaluate` is asked at the landings
    of every script, entry steps included; a breakpoint's own is asked at the landings of
    the script it runs. What it is for is the value that exists only after a step --
    `$returnValue` after a step out.
    """
    out = list(scenario.get("landing_evaluate", []) or [])
    if reason == "entry" and scenario.get("entry_steps"):
        return out
    for breakpoint in scenario.get("breakpoints", []):
        if line is not None and breakpoint.get("line") == line:
            out += breakpoint.get("landing_evaluate", []) or []
            break
    return out


def _evaluate_at_landing(client: DapClient, thread_id: int, expressions: list[str],
                         landing: dict) -> None:
    """Evaluate `expressions` in the top frame a step landed in, into `landing["evaluate"]`,
    in the shape a breakpoint stop records them.

    A landing is captured shallow and keeps no frame id, so the top frame is asked for
    again; that request is made only where the scenario opts in, so the exchange of a
    scenario that does not is unchanged too. A landing with no frame has nothing to
    evaluate in and records no `evaluate` at all -- its empty `frames` is already the
    divergence. An adapter that dies under an evaluation is recorded on the expression
    and on the landing, the way a stop records it, and stops the script.
    """
    if not landing.get("frames"):
        return
    try:
        frames = client.body(client.request(
            "stackTrace", {"threadId": thread_id, "levels": 1})).get("stackFrames", []) or []
    except DapExited as exc:
        landing["adapter_exited"] = str(exc)
        return
    except DapError as exc:
        landing["evaluate"] = {expression: {"success": False, "message": str(exc)}
                               for expression in expressions}
        return
    frame_id = frames[0].get("id") if frames else None
    landing["evaluate"] = {}
    for expression in expressions:
        try:
            response = client.request(
                "evaluate",
                {"expression": expression, "frameId": frame_id, "context": "watch"},
                required=False,
            )
            landing["evaluate"][expression] = _evaluated(client, response)
        except DapExited as exc:
            landing["evaluate"][expression] = {"success": False, "message": str(exc),
                                               "adapter_exited": True}
            landing["adapter_exited"] = str(exc)
            return
        except DapError as exc:
            landing["evaluate"][expression] = {"success": False, "message": str(exc)}


def _landing_line(landing: dict) -> int | None:
    frames = landing.get("frames") or []
    return frames[0].get("line") if frames else None


def _run_steps(client: DapClient, scenario: dict, thread_id: int, steps: list[str],
               capture: Capture, expressions: list[str] | None = None) -> list[dict]:
    """Issue a step script from a stop and record where each step landed.

    Where a step lands is a real differentiator and one the variables tree cannot reach:
    two debuggers agree about the value of `x` and disagree about whether stepping into a
    property getter enters the getter, whether an `await` resumes in the user's method or
    in the state machine, and whether a compiler-generated method is stepped over or into.
    netcoredbg's own suite asserts exactly this and nothing else about a step -- the
    reason is `step` and the line is the labelled one -- so a landing records the stop
    reason, the marker and the frames, and not the variables tree: the depth of the frame
    list is what separates a step-in from a step-over.

    `expressions` (`landing_evaluate`) are evaluated at each landing when the scenario
    asks: a value that exists only after a step, such as `$returnValue` after a step
    out, cannot be asked at the breakpoint the script started from.
    """
    landings: list[dict] = []
    for step in steps:
        command = STEP_REQUESTS.get(step)
        if command is None:
            known = ", ".join(sorted(STEP_REQUESTS))
            raise RuntimeError(f"unknown step {step!r}; expected one of: {known}")

        client.request(command, {"threadId": thread_id}, required=False)
        try:
            stopped = client.wait_event(("stopped", *PROGRAM_ENDED), timeout=30)
        except DapError as exc:
            # A step the adapter never answers at all -- record it and stop, rather than
            # blocking on a stop that is never coming.
            landings.append({"request": step, "reason": "<no stop>", "error": str(exc)})
            break
        if stopped.get("event") != "stopped":
            # Stepping off the end of the program is a legitimate answer to a step script,
            # and the adapter says so: it is not the same thing as silence, so it gets its
            # own reason, and nothing after it is waited for.
            landings.append({"request": step, "reason": "<exited>"})
            capture.ended = True
            break

        thread_id = client.body(stopped).get("threadId", thread_id)
        landing = _capture_stop(client, stopped, scenario, deep=False)
        landing["request"] = step
        if not landing["frames"]:
            capture.data["stops_without_stack"] += 1
        landings.append(landing)
        if expressions and not landing.get("adapter_exited"):
            _evaluate_at_landing(client, thread_id, expressions, landing)
            if landing.get("adapter_exited"):
                # Kept, with the expression that did it; every later step would only
                # record the same absence, and the resume after it is the run's error.
                break
    return landings


def spawn_debuggee(program: str, cwd: str, args: list[str]) -> subprocess.Popen:
    """Start the corpus program outside any debugger, for a scenario that attaches. Its
    output is not ours to relay and is discarded; the pid is what matters. A module-level
    function so the controls can stand in a fake."""
    return subprocess.Popen(["dotnet", program, *args], cwd=cwd,
                            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def run_scenario(adapter, scenario: dict, program: str, cwd: str) -> Capture:
    """Launch `program` under `adapter`, hit the scenario's breakpoints, record everything."""
    # The arm's adapter half (`hexdbg-always` for hexdbg in `always`; run.py hands it over
    # as `_adapter_label`), so two hexdbg arms in one scenario write two DAP logs, not one.
    capture = Capture(scenario["name"], scenario.get("_adapter_label") or adapter.name,
                      scenario.get("target", ""))
    log: list = []
    # The project directory, for naming a frame's source relative to it; on the run's own
    # copy of the scenario, like `_known_messages`.
    scenario["_cwd"] = cwd
    client = DapClient(adapter.argv(), cwd=cwd, log=log)
    # A scenario that attaches starts the program itself and hands the adapter its pid;
    # netcoredbg's attach test does exactly that, with a debuggee that sleeps long enough
    # for the attach and the breakpoints to land. The process is the harness's to clean
    # up if the adapter did not.
    debuggee = None

    try:
        client.request("initialize", adapter.initialize_args(), timeout=30)

        # launch (or attach) is answered only after configurationDone, so it cannot be
        # awaited inline.
        if scenario.get("attach"):
            debuggee = spawn_debuggee(program, cwd, list(scenario.get("args", []) or []))
            launch = client.request_async("attach", adapter.attach_args(debuggee.pid, scenario))
            request_name = "attach"
        else:
            launch = client.request_async("launch", adapter.launch_args(program, cwd, scenario))
            request_name = "launch"
        client.wait_event("initialized", timeout=30)

        initial = _set_documents(client, cwd, scenario, scenario["breakpoints"])
        capture.data["breakpoints"] = initial["breakpoints"]
        _remember_messages(scenario, initial["breakpoints"])

        # Exception filters in force from the start, sent where a client sends them:
        # after the breakpoints, before configurationDone. Only when the scenario says
        # so; a scenario without the knob sends nothing, so every capture taken before it
        # existed is unchanged, and what an adapter does with *no* filters set is itself
        # recorded rather than assumed.
        if scenario.get("exception_breakpoints") is not None:
            capture.data["exception_breakpoints"] = _set_exception_breakpoints(
                client, scenario["exception_breakpoints"])

        # Function breakpoints declared for before the launch, each set sent and recorded
        # in turn: netcoredbg's own test sends two, the second changing a condition, and
        # what an adapter answers to the re-set is part of the record.
        initial_sets = _function_sets_for(scenario, None, None)
        if initial_sets:
            capture.data["function_breakpoints"] = [
                _set_function_breakpoints(client, entry) for entry in initial_sets]
            for sent in capture.data["function_breakpoints"]:
                _remember_messages(scenario, sent.get("breakpoints") or [])

        client.request("configurationDone")
        started = client.await_response(launch, request_name, timeout=60)
        if request_name == "attach":
            # Whether the adapter took the process at all is the first answer of an attach
            # scenario; a refusal is recorded and the run goes on to record the absence of
            # stops that follows.
            capture.data["attach"] = {"success": started.get("success")}
            if not started.get("success", True):
                capture.data["attach"]["message"] = started.get("message")

        # Breakpoints set into the *running* process: the program is left to run for
        # `after_ms` and then the document's set, and the function set, are sent while
        # nothing is stopped. That is what `VSCodeTestBreakpointWithoutStop` is about, and
        # a different code path in every adapter (the process has to be synchronised to
        # bind). The debuggee must be sleeping through it; a stop that arrives first is
        # recorded as the run's error rather than silently turning this into a stopped
        # set. `after_ms: 0` sends at once, for the controls.
        running = scenario.get("while_running")
        if running:
            time.sleep((running.get("after_ms") or 0) / 1000.0)
            record: dict[str, Any] = {"after_ms": running.get("after_ms") or 0}
            early = client.take_events("stopped")
            if early:
                record["stopped_first"] = [e.get("body", {}).get("reason") for e in early]
                raise RuntimeError(f"the program stopped ({record['stopped_first']}) before the "
                                   f"while-running set was sent; raise the debuggee's sleep")
            if running.get("breakpoints") is not None:
                record["breakpoints"] = _set_documents(
                    client, cwd, scenario, running["breakpoints"], required=False)
                _remember_messages(scenario, record["breakpoints"]["breakpoints"])
            if running.get("function_breakpoints") is not None:
                record["function_breakpoints"] = _set_function_breakpoints(
                    client, {"breakpoints": running["function_breakpoints"]})
                _remember_messages(scenario, record["function_breakpoints"].get("breakpoints") or [])
            capture.data["while_running"] = record

        # A breakpoint inside a loop or an iterator is hit more than once, so the number of
        # stops to capture is its own knob. Each hit is captured separately, which is what
        # makes state carried across iterations diffable.
        # A scenario driven entirely from the entry point declares no breakpoint it means
        # to *stop* at -- its breakpoints exist to influence stepping -- so the default
        # would be a budget it can never spend.
        default_stops = 1 if scenario.get("entry_steps") else len(scenario["breakpoints"])
        expected_stops = scenario.get("stops", default_stops)
        until_exit = expected_stops == UNTIL_EXIT
        if until_exit:
            expected_stops = MAX_STOPS
        declared_lines = {bp["line"] for bp in scenario["breakpoints"]}
        # How many times each line has been stopped at by a breakpoint, so a change
        # declared for the n-th hit lands on the n-th hit. Only stops the adapter itself
        # attributes to a breakpoint count: an exception stop on a line that also carries
        # a breakpoint is the same line but not another hit. Every line counts, not only
        # the declared ones, because a function breakpoint stops on a line the scenario
        # never set a line breakpoint on and a change can be anchored there.
        hits: dict[int, int] = {}
        # Breakpoints a step script walked onto. A step can land on a line the run was
        # still expecting to *reach*: netcoredbg stepping straight past a property getter
        # lands two statements further on, and execution is then already stopped there, so
        # continuing will never fire that breakpoint again. Left unaccounted the run waits
        # out its timeout for a stop that cannot come -- so the budget counts it here, and
        # the landing itself records where the arm actually went.
        walked_onto: set[int] = set()
        captured = 0
        while captured < expected_stops:
            if capture.ended:
                # The program is over and the capture is still owed a stop. That is the
                # answer for this arm -- sharpdbg ignoring stopAtEntry on a scenario with
                # no breakpoints runs straight to exit -- so record it where it can be
                # judged and move on. Waiting would only wait out the timeout. A run to
                # exit is owed nothing: ending is how it finishes.
                if not until_exit:
                    capture.data["exited_before_stop"] = True
                break
            stopped = client.wait_event(("stopped", *PROGRAM_ENDED), timeout=60)
            if stopped.get("event") != "stopped":
                capture.ended = True
                continue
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
            if record.get("adapter_exited"):
                raise DapExited(record["adapter_exited"])
            if until_exit and captured >= MAX_STOPS:
                raise RuntimeError(
                    f"{MAX_STOPS} stops and the program has not ended; giving up rather "
                    "than capturing without bound"
                )

            here = _landing_line(record)
            if record.get("reason") == "breakpoint" and here is not None:
                hits[here] = hits.get(here, 0) + 1
            steps = _steps_for(scenario, here, record.get("reason"))
            if steps:
                record["steps"] = _run_steps(
                    client, scenario, thread_id, steps, capture,
                    _landing_expressions_for(scenario, here, record.get("reason")))
                for landing in record["steps"]:
                    line = _landing_line(landing)
                    if line in declared_lines and line != here and line not in walked_onto:
                        walked_onto.add(line)
                        captured += 1

            if capture.ended:
                continue  # the step script ran the program out; nothing to continue

            # Filter changes go last, after everything at this stop is recorded and just
            # before the resume they govern; the record keeps the request and the answer
            # so a later stop's presence or absence can be read against what was asked.
            if record.get("reason") == "breakpoint":
                for change in _filter_changes_for(scenario, here, hits.get(here, 0)):
                    record.setdefault("exception_breakpoints", []).append(
                        _set_exception_breakpoints(client, change))
                for entry in _function_sets_for(scenario, record.get("marker"), hits.get(here, 0)):
                    sent = _set_function_breakpoints(client, entry)
                    _remember_messages(scenario, sent.get("breakpoints") or [])
                    record.setdefault("function_breakpoints", []).append(sent)
                for entry in _breakpoint_changes_for(scenario, record.get("marker"), hits.get(here, 0)):
                    changed = _set_documents(client, cwd, scenario, entry["breakpoints"], required=False)
                    _remember_messages(scenario, changed.get("breakpoints") or [])
                    record.setdefault("breakpoints_set", []).append(changed)
            client.request("continue", {"threadId": thread_id}, required=False)

        if not capture.ended:
            try:
                client.wait_event(PROGRAM_ENDED, timeout=30)
            except DapError:
                pass  # an adapter that says neither is not worth failing a capture over

        # A logpoint's whole answer is a line in the console, written while nothing is
        # stopped, so it is collected once the run is over rather than at a stop. Only
        # where the scenario sends one: a capture without logpoints is unchanged.
        if _logs_anything(scenario):
            capture.data["console"] = _console_output(client, cwd)
    except Exception as exc:
        capture.error("run", exc)
    finally:
        client.close()
        if debuggee is not None and debuggee.poll() is None:
            try:
                debuggee.kill()
            except OSError:
                pass

    capture.data["log_tail"] = [
        entry for kind, entry in log if kind in ("stderr", "reader-error")
    ][-20:]
    _write_dap_log(capture, log)
    return capture


def _write_dap_log(capture: Capture, log: list) -> None:
    """The whole exchange, one JSON line per message, when `DIFFTEST_DAP_LOG` names a
    directory. Not part of the capture: a transcript is evidence for an upstream report or
    for reading a race (README "A stopped event delivered twice"), and it is the adapter's
    raw words, un-normalised, so it never goes through the differ."""
    directory = os.environ.get("DIFFTEST_DAP_LOG")
    if not directory:
        return
    import json
    os.makedirs(directory, exist_ok=True)
    name = f"{capture.data['scenario']}_{capture.data['adapter']}_{capture.data['target']}.jsonl"
    with open(os.path.join(directory, name), "w", encoding="utf-8") as fh:
        for kind, entry in log:
            fh.write(json.dumps({"kind": kind, "message": entry}, default=str) + "\n")


def _capture_stop(client: DapClient, stopped: dict, scenario: dict, deep: bool = True) -> dict:
    """Record one stop. `deep=False` records only where it is — reason, marker, frames —
    which is all a step landing is about, and keeps a long step script from expanding the
    variables tree once per step."""
    body = client.body(stopped)
    thread_id = body.get("threadId", 1)
    record: dict[str, Any] = {
        "reason": body.get("reason"),
        "marker": None,
        "frames": [],
    }
    if deep:
        record["scopes"] = []
        record["evaluate"] = {}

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
            "source": _relative_source(f.get("source") or {}, scenario.get("_cwd")),
        }
        for f in frames
    ]
    if not frames:
        return record

    record["marker"] = _marker_at(scenario, frames[0].get("line"), record["frames"][0]["source"])
    if record["marker"] is None and deep and frames[0].get("line"):
        # A stop's identity is the line it stopped on, named when the line has a name.
        # The differ aligns `stops` on it, so a stop on an unnamed line -- an exception
        # thrown in a method the corpus put no marker in -- must still carry one, or the
        # whole list falls back to positional pairing and one missing stop becomes a
        # divergence at every stop after it. Step landings are not aligned this way and
        # keep the bare line.
        record["marker"] = f"line {frames[0]['line']}"
    if record["reason"] == "exception":
        # The event's own one-line account and the adapter's full one. `text` is what a
        # client shows in the stop banner; `exceptionInfo` is what it shows in the
        # exception pane, and the two are answered by different code in every adapter.
        record["text"] = body.get("text")
        try:
            record["exceptionInfo"] = _exception_info(client, thread_id)
        except DapExited as exc:
            record["adapter_exited"] = str(exc)
            return record
    if not deep:
        return record

    # What the adapter said about its breakpoints on the way here, when it said anything
    # worth a message. Only present when there was one, so a capture without is unchanged.
    messages = _breakpoint_messages(client, scenario.get("_known_messages") or set())
    if messages:
        record["breakpoint_messages"] = messages

    # The thread list, only where the scenario asks: it is a surface of its own, and a
    # capture taken before the knob existed is unchanged.
    if scenario.get("threads"):
        try:
            record["threads"] = _threads(client, thread_id)
        except DapExited as exc:
            record["adapter_exited"] = str(exc)
            return record

    frame_id = frames[0].get("id")
    depth = scenario.get("variables_depth", DEFAULT_DEPTH)
    try:
        scopes = client.body(client.request("scopes", {"frameId": frame_id})).get("scopes", [])
    except DapError as exc:
        scopes = []
        record["scopes"] = [{"name": "<error>", "variables": str(exc)}]

    # From here on the adapter can die under a request. When it does, the record keeps
    # everything captured up to that point plus the name of the request, and returns
    # normally; the stop loop turns `adapter_exited` into the run's one error. Raising
    # straight through would lose the partial record, and with it the step that did it.
    try:
        for scope in scopes:
            record["scopes"].append(
                {
                    "name": scope.get("name"),
                    "expensive": scope.get("expensive"),
                    "variables": _variables(client, scope.get("variablesReference", 0), depth),
                }
            )
    except DapExited as exc:
        record["adapter_exited"] = str(exc)
        return record

    for expression in _expressions_for(scenario, frames[0].get("line")):
        try:
            response = client.request(
                "evaluate",
                {"expression": expression, "frameId": frame_id, "context": "watch"},
                required=False,
            )
            record["evaluate"][expression] = _evaluated(client, response)
        except DapExited as exc:
            record["evaluate"][expression] = {"success": False, "message": str(exc),
                                              "adapter_exited": True}
            record["adapter_exited"] = str(exc)
            return record
        except DapError as exc:
            record["evaluate"][expression] = {"success": False, "message": str(exc)}

    # Sets run last, so the tree and the expressions above record the state *before* any
    # assignment; the read-back inside each step records the state after it. The field is
    # only present where a script is declared, so a capture without one is unchanged.
    sets = _sets_for(scenario, frames[0].get("line"))
    if sets:
        record["set"] = {}
        try:
            _run_sets(client, frame_id, scopes, sets, record["set"])
        except DapExited as exc:
            record["adapter_exited"] = str(exc)

    return record
