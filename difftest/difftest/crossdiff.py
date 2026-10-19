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
from .run import load_capture, report_pair

HERE = Path(__file__).resolve().parent.parent


class _Accept:
    """The subset of run.py's args that report_pair reads.

    Every field report_pair touches has to exist here, with run.py's shape: `accept_only`
    is a list of globs there, and the first `--accept` on a real crossdiff (2026-09-05)
    died on the missing `accept_left` before recording anything.
    """

    def __init__(self, note=None, only=None, verdict="expected", as_rule=False,
                 left=None, right=None, pair=None):
        self.accept = note
        self.accept_only = list(only) if only else None
        self.verdict = verdict
        self.as_rule = as_rule
        self.accept_left = left
        self.accept_right = right
        self.accept_pair = pair


def _meta_of(directory: Path) -> dict:
    meta = directory / "_meta.json"
    if meta.is_file():
        return json.loads(meta.read_text(encoding="utf-8"))
    return {}


def _platform_of(directory: Path, fallback: str) -> str:
    return _meta_of(directory).get("platform", fallback)


def _note_runtimes(left_dir: Path, right_dir: Path, there: str, here: str) -> None:
    """Say when the two archives were taken on different runtime patches.

    A platform difference and a patch difference look the same in a stack: the first
    crossdiff found CoreLib frames at different lines on the two machines, and the
    machines turned out to run 10.0.1 and 10.0.11. The archive has to carry the version
    for the report to say which axis it is looking at; older archives carry none.
    """
    left, right = _meta_of(left_dir).get("runtimes"), _meta_of(right_dir).get("runtimes")
    if left is None and right is None:
        print("NOTE neither archive records its runtime versions (dumped before they were "
              "kept); a CoreLib line or frame difference may be a patch, not a platform")
    elif left != right:
        print(f"NOTE runtimes differ: {there} has {left}, {here} has {right}; a CoreLib "
              f"line or frame difference may be the patch, not the platform")


def _note_func_eval(name: str, left_dir: Path, right_dir: Path, arms: set[str],
                    there: str, here: str) -> None:
    """Say when an arm compared on both sides ran in two func-eval modes, or when only one
    side recorded its mode.

    hexdbg's mode is in its arm's name whenever it is not the default, so two archives on
    one harness cannot disagree; an archive dumped before the setting existed records no
    mode, and its hexdbg arm ran the engine that had none (today's `never`). Comparing that
    with an `onRequest` capture is the mode axis, not the platform axis, and the lazy rows
    are where it shows.
    """
    left = _meta_of(left_dir).get("func_eval") or {}
    right = _meta_of(right_dir).get("func_eval") or {}
    for arm in sorted(arms):
        label = arm.replace("_", "/")
        a, b = left.get(label), right.get(label)
        if a == b:
            continue
        if a is None or b is None:
            if not label.startswith("hexdbg"):
                continue
            print(f"\nNOTE {name} {label}: only {here if a is None else there} records a "
                  f"func-eval mode ({b or a}); the other was dumped before the setting, so a "
                  f"difference here may be the mode, not the platform")
        else:
            print(f"\nNOTE {name} {label}: func-eval {a} on {there}, {b} on {here}; a "
                  f"difference here may be the mode, not the platform")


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
    one_sided: dict[str, list[str]] = {}
    first = shared[0]
    _note_runtimes(left_scenarios[first], right_scenarios[first],
                   _platform_of(left_scenarios[first], left_root.name),
                   _platform_of(right_scenarios[first], right_root.name))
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
        left_arms = {p.stem for p in left_dir.glob("*.json") if p.stem != "_meta"}
        right_arms = {p.stem for p in right_dir.glob("*.json") if p.stem != "_meta"}
        arms = left_arms & right_arms
        # An arm one archive has and the other does not -- `hexdbg-always/net10.0`, added
        # on one machine, until the others re-dump -- cannot be compared, and is said to be
        # so here and again at the end, never dropped without a word.
        for arm, side in [(a, left_root) for a in sorted(left_arms - right_arms)] + \
                         [(a, right_root) for a in sorted(right_arms - left_arms)]:
            label = arm.replace("_", "/")
            print(f"\nNOTE {name}: {label} is only in {side}; not compared")
            one_sided.setdefault(label, []).append(f"{name} ({side})")
        _note_func_eval(name, left_dir, right_dir, arms, there, here)
        if not arms:
            print(f"\n{name}: no arm captured on both platforms")
            exit_code |= 1
            continue

        before = (len(store.entries), len(store.rules))
        for arm in sorted(arms):
            left = load_capture(left_dir / f"{arm}.json")
            right = load_capture(right_dir / f"{arm}.json")
            pair = f"{name} {arm.replace('_', '/')} on {there} vs {here}"
            print(f"\n===== {pair} =====")
            result = diffing.triage(diffing.diff(left, right), pair, store)
            exit_code |= report_pair(result, pair, store, accept, there, here)

        # Only a store that gained something is written: an --accept aimed at one
        # scenario must not leave an empty judgement file behind every other one.
        if accept.accept and (len(store.entries), len(store.rules)) != before:
            store.save()
    for label, where in sorted(one_sided.items()):
        print(f"\nNOTE {label} was not compared in {len(where)} scenario(s): it is in one "
              f"archive only ({', '.join(where)}). Re-dump the other machine to compare it.")
    return exit_code


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("baseline", help="a --dump root taken on one platform")
    parser.add_argument("other", help="a --dump root taken on another")
    parser.add_argument("--accept", metavar="NOTE", help="record untriaged divergences")
    parser.add_argument("--accept-only", metavar="GLOB", action="append",
                        help="with --accept, only paths matching GLOB; may be repeated")
    parser.add_argument("--accept-left", metavar="GLOB", default=None,
                        help="with --accept, only where the baseline's value matches GLOB")
    parser.add_argument("--accept-right", metavar="GLOB", default=None,
                        help="with --accept, only where the other side's value matches GLOB")
    parser.add_argument("--accept-pair", metavar="GLOB", default=None,
                        help="with --accept, only pairings matching GLOB (e.g. '*sharpdbg*')")
    parser.add_argument("--verdict", default="expected")
    parser.add_argument("--as-rule", action="store_true",
                        help="with one --accept-only, record a path rule scoped to the "
                             "pairing instead of fingerprinted entries")
    parser.add_argument("--adjudications", default=None)
    args = parser.parse_args(argv)
    if (args.accept_only or args.as_rule or args.accept_left or args.accept_right
            or args.accept_pair) and not args.accept:
        parser.error("--accept-only/--accept-left/--accept-right/--accept-pair/--as-rule "
                     "need --accept")
    if args.as_rule and len(args.accept_only or []) != 1:
        parser.error("--as-rule needs exactly one --accept-only")

    code = compare(Path(args.baseline), Path(args.other), args.adjudications,
                   _Accept(args.accept, args.accept_only, args.verdict, args.as_rule,
                           args.accept_left, args.accept_right, args.accept_pair))
    print("\nRESULT:", "green (no untriaged platform divergences)" if code == 0
          else "untriaged platform divergences present — triage them")
    return code


if __name__ == "__main__":
    sys.exit(main())
