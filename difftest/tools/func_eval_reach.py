"""Which scenarios a hexdbg func-eval mode changes: the list the `hexdbg-always` arm runs in.

    cd difftest
    python tools/func_eval_reach.py ../captures-linux-x64 --out ../reach-always
    python tools/func_eval_reach.py ../captures-linux-x64 --out ../reach-always --only usings

For every scenario that carries a hexdbg arm, runs hexdbg alone in `--mode` (default
`always`), normalises the capture exactly as `run.py` does, and diffs it against the
default arm's capture (`hexdbg_net10.0.json`) in ARCHIVE -- a whole-suite `--dump` taken on
the same engine and the same box. A scenario with no rows is one the mode does not reach;
the `hexdbg-always/net10.0` arm is declared only where this finds rows that are the mode's
(2026-10-19: comparer, usings, nc-evaluate, nc-evalarraysindexers, nc-exceptionbreakpoint,
nc-nojmcexceptionbreakpoint; the same night, with the second slice's calls, graphs and linq;
with step 3's escalation, nc-extensionmethods; with step 4's rendering, display, members,
shapes and views; with step 5's struct values and strings for made calls, collections,
generics and nc-variables).
Re-run it when func-eval grows (EVALUATOR.md section 8 question 10's steps 3-5) and add the
arm where new rows appear. ARCHIVE must be dumped on the same engine as the run: the default
arm moves too (an offer where a refusal was).

Read the rows before believing a count: a race the default arm can lose on its own -- the
await-continuation frame split in `stepping`, the thread list in `threads`, the raw bytes of
an exception's `_stackTrace` in `graphs` -- shows here too, and is not the mode. About five
seconds a scenario: only the one arm is launched.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(HERE))

from difftest import adapters, diffing, normalize, run  # noqa: E402
from difftest.capture import run_scenario  # noqa: E402


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("archive", help="a whole-suite --dump root with the default hexdbg arm")
    parser.add_argument("--mode", default="always", choices=["never", "always"])
    parser.add_argument("--out", metavar="DIR", help="also write each mode capture to DIR")
    parser.add_argument("--only", metavar="NAME", action="append", help="these scenarios only")
    parser.add_argument("-v", "--verbose", action="store_true", help="print every row")
    args = parser.parse_args(argv)

    files = sorted((HERE / "scenarios").glob("*.json"))
    files += sorted((HERE / "scenarios" / "ported").glob("*.json"))
    reached = []
    for path in files:
        scenario = json.loads(path.read_text(encoding="utf-8"))
        name = scenario["name"]
        if args.only and name not in args.only:
            continue
        default = [a for a in scenario["arms"]
                   if adapters.arm_name(a, scenario) == "hexdbg/net10.0"]
        if not default:
            continue
        reference = Path(args.archive) / name / "hexdbg_net10.0.json"
        if not reference.is_file():
            print(f"{name}: no hexdbg/net10.0 capture in {args.archive}; skipped")
            continue
        project = (path.parent / scenario["project"]).resolve()
        run.resolve_breakpoints(scenario, project)
        arm = dict(default[0], func_eval=args.mode)
        label = adapters.arm_name(arm, scenario)
        dll = run.build(project, arm["framework"])
        scoped = dict(scenario, target=arm["framework"], _known_messages=set(), _arm=arm,
                      _adapter_label=label.split("/")[0])
        capture = run_scenario(adapters.get("hexdbg"), scoped, str(dll), str(project))
        data = normalize.normalize(normalize.capture_key(capture.data), capture.data.get("target"))
        if args.out:
            out = Path(args.out) / name
            out.mkdir(parents=True, exist_ok=True)
            (out / (label.replace("/", "_") + ".json")).write_text(
                json.dumps(data, indent=2) + "\n", encoding="utf-8")
        rows = diffing.diff(run.load_capture(reference), data)
        print(f"{name}: {len(rows)} row(s) differ from hexdbg/net10.0"
              + (f", errors: {capture.data['errors']}" if capture.data["errors"] else ""))
        if rows:
            reached.append(name)
        for row in rows if args.verbose else rows[:3]:
            print(f"    {row['path']}\n        default: {row['left'][:160]}\n"
                  f"        {args.mode}: {row['right'][:160]}")
    print(f"\n{len(reached)} scenario(s) with rows (read them; a race is not the mode): "
          + ", ".join(reached))
    return 0


if __name__ == "__main__":
    sys.exit(main())
