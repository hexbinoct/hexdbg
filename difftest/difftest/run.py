"""CLI: build a scenario's corpus program, capture it under each arm, diff, triage.

    python -m difftest.run scenarios/basics.json
    python -m difftest.run scenarios/basics.json --show-captures
    python -m difftest.run scenarios/basics.json --accept "known netcoredbg paging quirk"

An "arm" is an (adapter, target-framework) pair. Diffing one adapter across two runtimes
is a real differential axis and is what lets this harness prove itself before a second
debugger exists — the machinery is identical when our engine becomes the second arm.
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path

from . import adapters, diffing, normalize
from .capture import run_scenario

HERE = Path(__file__).resolve().parent.parent


def build(project: Path, framework: str) -> Path:
    """dotnet build the corpus program, return the built dll."""
    result = subprocess.run(
        ["dotnet", "build", str(project), "-f", framework, "-c", "Debug", "-v", "q", "--nologo"],
        capture_output=True,
        text=True,
    )
    if result.returncode != 0:
        raise RuntimeError(f"build failed for {project.name} {framework}:\n{result.stdout}\n{result.stderr}")
    dll = project / "bin" / "Debug" / framework / f"{project.name}.dll"
    if not dll.is_file():
        raise RuntimeError(f"built but no dll at {dll}")
    return dll


BREAK_MARKER = re.compile(r"//\s*BREAK:\s*(\S+)")


def resolve_breakpoints(scenario: dict, project: Path) -> None:
    """Turn `{"marker": "name"}` breakpoints into line numbers.

    Hardcoded line numbers are a silent-failure mode: edit the corpus program, the
    scenario stops somewhere else, and the diff comes back empty and green for the wrong
    reason. A marker comment moves with the statement it is on.
    """
    source = project / scenario["source"]
    lines = source.read_text(encoding="utf-8").splitlines()
    markers: dict[str, int] = {}
    for number, text in enumerate(lines, start=1):
        found = BREAK_MARKER.search(text)
        if found:
            name = found.group(1)
            if name in markers:
                raise RuntimeError(f"{source.name}: duplicate BREAK marker {name!r}")
            markers[name] = number

    # Every marker in the source, not just the ones a breakpoint is set on: a step lands
    # where the debugger decides to land, and naming that line is what lets the diff say
    # which arm went where.
    scenario["markers"] = markers

    for breakpoint in scenario["breakpoints"]:
        if "line" in breakpoint:
            continue
        name = breakpoint["marker"]
        if name not in markers:
            known = ", ".join(sorted(markers)) or "(none)"
            raise RuntimeError(
                f"{source.name}: no `// BREAK: {name}` marker; found: {known}"
            )
        breakpoint["line"] = markers[name]


def run_one(args, scenario_arg: str) -> int:
    scenario_path = Path(scenario_arg).resolve()
    scenario = json.loads(scenario_path.read_text(encoding="utf-8"))
    project = (scenario_path.parent / scenario["project"]).resolve()
    resolve_breakpoints(scenario, project)

    arms = scenario["arms"]
    captures = []
    print(f"scenario  : {scenario['name']}")
    print(f"project   : {project}")
    print(f"arms      : {', '.join(a['adapter'] + '/' + a['framework'] for a in arms)}")
    print(f"breaks    : {', '.join(str(b['line']) + ' (' + b.get('marker', 'line') + ')' for b in scenario['breakpoints'])}")
    print()

    for arm in arms:
        adapter = adapters.get(arm["adapter"])
        reason = adapter.available()
        if reason:
            print(f"SKIP {arm['adapter']}/{arm['framework']}: {reason}")
            return 2
        dll = build(project, arm["framework"])
        scoped = dict(scenario, target=arm["framework"])
        capture = run_scenario(adapter, scoped, str(dll), str(project))
        captures.append((f"{arm['adapter']}/{arm['framework']}", capture.data))

        stops = len(capture.data["stops"])
        errors = capture.data["errors"]
        status = "ok" if stops and not errors else "PROBLEM"
        print(f"  {status:8} {arm['adapter']}/{arm['framework']}: {stops} stop(s)")
        for err in errors:
            print(f"           {err['where']}: {err['error']}")
        for line in capture.data.get("log_tail", [])[-5:]:
            print(f"           | {line}")

    normalised = [
        (name, normalize.normalize(normalize.capture_key(data), data.get("target")))
        for name, data in captures
    ]

    if args.dump:
        dump_dir = Path(args.dump)
        dump_dir.mkdir(parents=True, exist_ok=True)
        for name, data in normalised:
            out = dump_dir / (name.replace("/", "_") + ".json")
            out.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
            print(f"  dumped {out}")

    if args.show_captures:
        for name, data in normalised:
            text = json.dumps(data, indent=2)
            print(f"\n----- capture: {name} ({len(text)} bytes) -----")
            print(text[:8000])
            if len(text) > 8000:
                print(f"... truncated at 8000 of {len(text)} bytes; use --dump for all of it")

    if len(normalised) < 2:
        print("\nonly one arm captured; nothing to diff")
        return 1

    adjudications_path = Path(args.adjudications) if args.adjudications else (
        scenario_path.parent / "adjudications" / f"{scenario['name']}.json"
    )
    store = diffing.Adjudications(adjudications_path)

    exit_code = 0
    base_name, base_data = normalised[0]
    for name, data in normalised[1:]:
        pair = f"{base_name} vs {name}"
        divergences = diffing.diff(base_data, data)
        result = diffing.triage(divergences, pair, store)

        print(f"\n===== {pair} =====")
        by_verdict: dict[str, int] = {}
        for item in result["judged"]:
            by_verdict[item["verdict"]] = by_verdict.get(item["verdict"], 0) + 1
        judged_summary = ", ".join(f"{v}={n}" for v, n in sorted(by_verdict.items())) or "none"
        print(f"divergences: {len(divergences)}  judged: {len(result['judged'])} "
              f"({judged_summary})  untriaged: {len(result['untriaged'])}")
        # `expected` is the only verdict that blesses a divergence as correct. Everything
        # else — `flaky` timing noise, a `gap` where one arm is genuinely worse, or a
        # verdict someone typo'd — is called out by name so it cannot quietly become the
        # norm (ROADMAP 6.4: "debugger tests are racy by nature").
        for verdict, count in sorted(by_verdict.items()):
            if verdict != "expected":
                print(f"  NOTE {count} divergence(s) recorded as '{verdict}', "
                      f"not blessed as correct")

        for item in result["judged"]:
            print(f"  [{item['verdict']}] {item['path']}  ({item['note']})")

        accepted = 0
        for item in result["untriaged"]:
            print(f"  UNTRIAGED {item['path']}")
            print(f"      {base_name}: {item['left']}")
            print(f"      {name}: {item['right']}")
            if not args.accept:
                continue
            if args.accept_only and not diffing.path_matches(item["path"], args.accept_only):
                continue
            accepted += 1
            if not args.as_rule:
                store.record(item["key"], item, pair, args.verdict, args.accept)

        if args.accept and args.as_rule and accepted:
            store.add_rule(args.accept_only, pair, args.verdict, args.accept)

        if result["untriaged"]:
            remaining = len(result["untriaged"]) - accepted
            if accepted:
                kind = "rule" if args.as_rule else "adjudication(s)"
                print(f"  -> recorded {accepted} divergence(s) as {args.verdict!r} ({kind})")
            if remaining:
                print(f"  -> {remaining} still untriaged")
                exit_code = 1

    if args.accept:
        store.save()
        print(f"\nadjudications written to {adjudications_path}")

    print("\nRESULT:", "green (no untriaged divergences)" if exit_code == 0
          else "untriaged divergences present — triage them, do not assume they are bugs")
    return exit_code


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="hexdbg differential correctness harness")
    parser.add_argument("scenario", nargs="+", help="one or more scenario json files")
    parser.add_argument("--show-captures", action="store_true",
                        help="print each normalised capture (truncated; prefer --dump)")
    parser.add_argument("--dump", metavar="DIR",
                        help="write each full normalised capture to DIR as json")
    parser.add_argument("--accept", metavar="NOTE",
                        help="record untriaged divergences with this note (see --accept-only)")
    parser.add_argument("--accept-only", metavar="GLOB",
                        help="with --accept, record only divergences whose path matches GLOB. "
                             "Triage is per-class work: one cause, one note, one verdict. "
                             "Accepting a whole run under a single note is how a real "
                             "divergence gets buried under a plausible sentence.")
    parser.add_argument("--verdict", default="expected",
                        help="verdict to record (default: expected). `expected` is the only "
                             "one that blesses a divergence as correct; `flaky` is timing "
                             "noise; `gap` is a real difference where one arm is worse.")
    parser.add_argument("--as-rule", action="store_true",
                        help="record one path rule (pattern = --accept-only, scoped to this "
                             "arm pairing) instead of a fingerprinted entry per divergence. "
                             "For a single cause with many or value-unstable instances.")
    parser.add_argument("--adjudications", default=None, help="override adjudications file")
    args = parser.parse_args(argv)

    if args.as_rule and not args.accept_only:
        parser.error("--as-rule needs --accept-only: a rule without a pattern would match "
                     "every path in the scenario and blind the harness permanently")
    if (args.accept_only or args.as_rule) and not args.accept:
        parser.error("--accept-only/--as-rule only apply with --accept NOTE")

    results = {}
    for scenario_arg in args.scenario:
        try:
            results[scenario_arg] = run_one(args, scenario_arg)
        except Exception as exc:
            print(f"!! {scenario_arg}: {type(exc).__name__}: {exc}")
            results[scenario_arg] = 3
        print()

    if len(args.scenario) > 1:
        print("=" * 62)
        label = {0: "green", 1: "untriaged", 2: "unavailable", 3: "error"}
        for name, code in results.items():
            print(f"  {label.get(code, code):12} {Path(name).stem}")
    return max(results.values()) if results else 3


if __name__ == "__main__":
    sys.exit(main())
