"""Report, and optionally prune, adjudications that nothing matches any more.

    python -m difftest.stale captures-win-x64                         # this platform's view
    python -m difftest.stale captures-win-x64 captures-osx-arm64      # every platform's, the real answer
    python -m difftest.stale captures-win-x64 captures-osx-arm64 --prune
    python -m difftest.stale captures-win-x64 --only nc-breakpoint --only nc-funcbreak

Every archive must be as new as the engine that recorded the entries. An archive taken
before a milestone still holds that milestone's old refusals, so its captures match the
very entries the milestone made stale and the prune quietly does nothing.

Each argument is a `--dump` root, the same archive `crossdiff` reads. Every scenario in
every root is re-diffed exactly as `run.py --from-dump` would, against the scenario's
adjudications file, and what the file holds that no capture matched is reported: one
line per class, the way triage recorded it.

Why offline, over several archives, rather than a flag on a live run: an entry is keyed on
the pairing and both values, and a value can be right on one platform only. netcoredbg's
pool-thread frame count differs on macOS, and its entries would be stale on Windows and
current on the Mac. A single run can only say what *it* did not match (`run.py --stale`
says exactly that); the set that is safe to prune is what no platform's captures match,
and this tool has the archives to ask. `--prune` refuses nothing, so hand it every
platform's archive before trusting it, and read the report first: the platforms covered
are printed at the top.

What is never pruned: `flaky` entries, recorded because they match only sometimes; and
rules, which are hand-written and are reported for a person to delete, since a rule
that matches nothing is either dead or a typo, and only its author knows which.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

from . import diffing
from .run import arm_names, load_capture

HERE = Path(__file__).resolve().parent.parent


def _scenario_files() -> list[Path]:
    found = sorted((HERE / "scenarios").glob("*.json"))
    found += sorted((HERE / "scenarios" / "ported").glob("*.json"))
    return found


def _platform_of(directory: Path) -> str:
    meta = directory / "_meta.json"
    if meta.is_file():
        return json.loads(meta.read_text(encoding="utf-8")).get("platform", directory.name)
    return directory.name


def _load(dump_dir: Path, scenario: dict) -> tuple[list, list[str]]:
    """The captures present for this scenario, in the scenario's arm order, and the arms
    that are not there. Lenient, like `run.load_dump`: an older archive taken before an
    arm existed (`hexdbg-always/net10.0` on a machine that has not re-dumped) still says
    what its other arms matched. Arms are named as `run.arm_names` names them."""
    present, missing = [], []
    for name in arm_names(scenario):
        path = dump_dir / (name.replace("/", "_") + ".json")
        if path.is_file():
            present.append((name, load_capture(path)))
        else:
            missing.append(name)
    return present, missing


def ask(store: diffing.Adjudications, normalised: list) -> None:
    """Put every comparison a live run makes to the store, the same pairs by the same
    names, so that afterwards `store.stale()` is the live run's answer."""
    base_name, base_data = normalised[0]
    for name, data in normalised[1:]:
        pair = f"{base_name} vs {name}"
        store.seen(pair)
        diffing.triage(diffing.diff(base_data, data), pair, store)
    for name, data in normalised:
        pair = f"{name} (self)"
        store.seen(pair)
        diffing.triage(diffing.self_check(data), pair, store)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("dump", nargs="+", help="one --dump root per platform")
    parser.add_argument("--only", metavar="NAME", action="append",
                        help="restrict to these scenarios (by name); may be repeated")
    parser.add_argument("--prune", action="store_true",
                        help="remove the stale entries (never flaky ones, never rules) and "
                             "rewrite the adjudications files")
    args = parser.parse_args(argv)

    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(encoding="utf-8", errors="replace")

    roots = [Path(d) for d in args.dump]
    for root in roots:
        if not root.is_dir():
            print(f"{root}: not a directory")
            return 3
    platforms = sorted({_platform_of(d) for root in roots for d in root.iterdir() if d.is_dir()})
    print(f"captures from {len(roots)} archive(s), platform(s): {', '.join(platforms) or 'unknown'}")
    if len(platforms) < 2:
        print("NOTE one platform only: an entry that matches on the other platform is "
              "stale here and current there. Prune from every platform's archive, or by hand.")

    stale_total = pruned_total = 0
    # Arms some archive lacks: an archive dumped before the arm existed. Their entries are
    # judged only from the archives that have them, and listed as unjudged when none does;
    # never counted stale for being absent.
    absent: set[str] = set()
    for scenario_path in _scenario_files():
        scenario = json.loads(scenario_path.read_text(encoding="utf-8"))
        name = scenario["name"]
        if args.only and name not in args.only:
            continue
        store_path = scenario_path.parent / "adjudications" / f"{name}.json"
        store = diffing.Adjudications(store_path)
        if not store.entries and not store.rules:
            continue

        covered = 0
        captures: list = []
        for root in roots:
            dump_dir = root / name
            if not dump_dir.is_dir():
                continue
            normalised, missing = _load(dump_dir, scenario)
            base = arm_names(scenario)[0]
            if not normalised or normalised[0][0] != base:
                print(f"\n{name}: {root} has no capture for the base arm {base}; skipped")
                continue
            if missing:
                print(f"\n{name}: {root} has no capture for {', '.join(missing)}; "
                      f"their pairings are not judged from it")
                absent.update(missing)
            ask(store, normalised)
            captures += [data for _, data in normalised]
            covered += 1
        if not covered:
            print(f"\n{name}: no archive holds it; nothing judged")
            continue

        stale = diffing.report_stale(store, f"{name} ({store_path.relative_to(HERE)})", captures)
        stale_total += stale
        if args.prune and stale:
            keys = [key for key, _ in store.stale()["entries"]]
            pruned_total += store.prune(keys)
            store.save()
            print(f"  -> pruned {len(keys)} entries, written to {store_path.relative_to(HERE)}")

    if absent:
        print(f"\nNOTE some archive has no capture for {', '.join(sorted(absent))}: entries "
              f"under those pairings are judged only from the archives that have one, and "
              f"are listed as not judged where none does")
    print(f"\nRESULT: {stale_total} stale entries"
          + (f", {pruned_total} pruned" if args.prune else ", none pruned (no --prune)"))
    return 0


if __name__ == "__main__":
    sys.exit(main())
