"""Diff two archived capture sets — the platform axis, offline.

    python -m difftest.crossdiff captures-linux-x64 captures-osx-arm64

Each argument is a `--dump` root: a directory of `<scenario>/<adapter>_<framework>.json`
plus a `_meta.json` saying which platform produced it. This compares each arm against
ITSELF on the other platform, which is the one question the arm-vs-arm axis structurally
cannot answer -- two debuggers that both changed behaviour on a platform still agree with
each other, and the suite stays green on both.

Offline on purpose. Running the suite twice on one machine cannot produce this comparison,
and re-running a scenario to compare it against a downloaded baseline (`run.py --baseline`)
answers a developer's question, not CI's: CI already has a capture from every platform and
should not re-run anything to compare them.

Judgements live in `scenarios/adjudications/platform/`, separate from the arm-vs-arm files,
because a platform difference is a different question and a note about one must not
silently cover the other.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

from . import diffing
from .run import report_pair

HERE = Path(__file__).resolve().parent.parent


class _Accept:
    """The subset of run.py's args that report_pair reads."""

    def __init__(self, note=None, only=None, verdict="expected", as_rule=False):
        self.accept = note
        self.accept_only = only
        self.verdict = verdict
        self.as_rule = as_rule


def _platform_of(directory: Path, fallback: str) -> str:
    meta = directory / "_meta.json"
    if meta.is_file():
        return json.loads(meta.read_text(encoding="utf-8")).get("platform", fallback)
    return fallback


def _scenarios(root: Path) -> dict[str, Path]:
    return {d.name: d for d in sorted(root.iterdir()) if d.is_dir()}


def compare(left_root: Path, right_root: Path, adjudications: Path | None,
            accept: _Accept) -> int:
    left_scenarios, right_scenarios = _scenarios(left_root), _scenarios(right_root)
    shared = sorted(set(left_scenarios) & set(right_scenarios))
    if not shared:
        print(f"no scenario appears in both {left_root} and {right_root}")
        return 2

    only_left = sorted(set(left_scenarios) - set(right_scenarios))
    only_right = sorted(set(right_scenarios) - set(left_scenarios))
    for label, names in (("only in " + str(left_root), only_left),
                         ("only in " + str(right_root), only_right)):
        if names:
            print(f"NOTE {len(names)} scenario(s) {label}: {', '.join(names)}")

    exit_code = 0
    for name in shared:
        left_dir, right_dir = left_scenarios[name], right_scenarios[name]
        there = _platform_of(left_dir, left_root.name)
        here = _platform_of(right_dir, right_root.name)
        if there == here:
            print(f"\nNOTE {name}: both captures say platform {there!r}; this can only "
                  f"find nondeterminism, not a platform difference.")

        store = diffing.Adjudications(
            Path(adjudications) if adjudications
            else HERE / "scenarios" / "adjudications" / "platform" / f"{name}.json"
        )
        arms = {p.stem for p in left_dir.glob("*.json") if p.stem != "_meta"}
        arms &= {p.stem for p in right_dir.glob("*.json") if p.stem != "_meta"}
        if not arms:
            print(f"\n{name}: no arm captured on both platforms")
            exit_code |= 1
            continue

        for arm in sorted(arms):
            left = json.loads((left_dir / f"{arm}.json").read_text(encoding="utf-8"))
            right = json.loads((right_dir / f"{arm}.json").read_text(encoding="utf-8"))
            pair = f"{name} {arm.replace('_', '/')} on {there} vs {here}"
            print(f"\n===== {pair} =====")
            result = diffing.triage(diffing.diff(left, right), pair, store)
            exit_code |= report_pair(result, pair, store, accept, there, here)

        if accept.accept:
            store.save()
    return exit_code


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("baseline", help="a --dump root taken on one platform")
    parser.add_argument("other", help="a --dump root taken on another")
    parser.add_argument("--accept", metavar="NOTE", help="record untriaged divergences")
    parser.add_argument("--accept-only", metavar="GLOB", help="restrict --accept to a path")
    parser.add_argument("--verdict", default="expected")
    parser.add_argument("--as-rule", action="store_true")
    parser.add_argument("--adjudications", default=None)
    args = parser.parse_args(argv)

    code = compare(Path(args.baseline), Path(args.other), args.adjudications,
                   _Accept(args.accept, args.accept_only, args.verdict, args.as_rule))
    print("\nRESULT:", "green (no untriaged platform divergences)" if code == 0
          else "untriaged platform divergences present — triage them")
    return code


if __name__ == "__main__":
    sys.exit(main())
