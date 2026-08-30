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
        if by_verdict.get("flaky"):
            print(f"  NOTE {by_verdict['flaky']} divergence(s) quarantined as flaky, "
                  f"not blessed as correct")

        for item in result["judged"]:
            print(f"  [{item['verdict']}] {item['path']}  ({item['note']})")

        for item in result["untriaged"]:
            print(f"  UNTRIAGED {item['path']}")
            print(f"      {base_name}: {item['left']}")
            print(f"      {name}: {item['right']}")
            if args.accept:
                store.record(item["key"], item, pair, "expected", args.accept)

        if result["untriaged"]:
            if args.accept:
                print(f"  -> recorded {len(result['untriaged'])} adjudication(s)")
            else:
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
                        help="record every untriaged divergence as expected, with this note")
    parser.add_argument("--adjudications", default=None, help="override adjudications file")
    args = parser.parse_args(argv)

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
