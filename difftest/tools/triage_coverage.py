"""Dry-run a set of triage classes against a run's untriaged divergences, before recording.

Read-only. It records nothing and touches no adjudication.

**Why this exists.** `CLAUDE.md` says triage is per-class work -- one cause, one note, one
verdict -- and that a rule or a glob which matches too much *blinds the harness and comes
back green*. That is not hypothetical: M2b nearly swept 89 entries of two unrelated causes
into one refusal note, and what caught it was checking that the path shapes named the *same
rows* before accepting rather than after. This makes that check mechanical.

Give it the runner's output (`difftest.run` or `difftest.crossdiff`) and a JSON list of classes. It prints, per class, exactly which
untriaged paths that class would claim and how many distinct answers they carry -- a class
whose rows carry several unrelated right-hand values is the shape of the M2b mistake. Then
it prints the two numbers that matter:

  * **unclaimed** -- divergences no class covers. Triage is not finished.
  * **claimed by more than one class** -- two notes fighting over one row. One of them is
    wrong about what it is describing.

A clean report is every item claimed exactly once, nothing unclaimed.

    python tools/triage_coverage.py <run-output.txt> <classes.json>

A class is `{"id", "scenarios": [...], "globs": [...], "verdict", "note"}` plus the optional
`"right"` / `"left"` value globs and `"pair"` (default `*hexdbg*`), matching what
`difftest.run` takes as `--accept-only`, `--accept-right`, `--accept-left` and
`--accept-pair`.
"""

import json
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from difftest import diffing  # noqa: E402


def untriaged_from(run_output: Path):
    """The UNTRIAGED items in the runner's own output, with the two values it printed."""
    items = []
    scenario = pairing = None
    lines = run_output.read_text(encoding="utf-8", errors="replace").splitlines()
    i = 0
    while i < len(lines):
        m = re.match(r"^scenario  : (\S+)", lines[i])
        if m:
            scenario = m.group(1)
        m = re.match(r"^===== (.+) =====", lines[i])
        if m:
            pairing = m.group(1)
            # `difftest.crossdiff` prints no "scenario  :" line; its section header is
            # "<scenario> <arm> on <platform> vs <platform>", so the scenario is its first word.
            if " on " in pairing and " vs " in pairing:
                scenario = pairing.split()[0]
        if lines[i].startswith("  UNTRIAGED ") and i + 2 < len(lines):
            items.append({
                "scenario": scenario,
                "pair": pairing,
                "path": lines[i][len("  UNTRIAGED "):],
                "left": lines[i + 1].split(": ", 1)[-1].strip(),
                "right": lines[i + 2].split(": ", 1)[-1].strip(),
            })
            i += 3
            continue
        i += 1
    return items


def claims(cls, item):
    """Whether `cls` would record `item`, by the same filters `difftest.run` applies."""
    if item["scenario"] not in cls["scenarios"]:
        return False
    if not diffing.path_matches(item["pair"], cls.get("pair", "*hexdbg*")):
        return False
    if not any(diffing.path_matches(item["path"], g) for g in cls["globs"]):
        return False
    if cls.get("right") and not diffing.path_matches(item["right"], cls["right"]):
        return False
    if cls.get("left") and not diffing.path_matches(item["left"], cls["left"]):
        return False
    return True


def main():
    if len(sys.argv) != 3:
        print(__doc__)
        return 2
    items = untriaged_from(Path(sys.argv[1]))
    classes = json.loads(Path(sys.argv[2]).read_text(encoding="utf-8"))

    print(f"{len(items)} untriaged item(s), {len(classes)} class(es)\n")
    claimed_by = {i: [] for i in range(len(items))}
    for cls in classes:
        hits = [i for i, it in enumerate(items) if claims(cls, it)]
        for i in hits:
            claimed_by[i].append(cls["id"])
        # The distinct right-hand answers a class covers. One cause usually gives one or
        # two; a long list is the M2b shape and wants a second look before recording.
        shapes = sorted({(items[i]["scenario"], items[i]["right"][:90]) for i in hits})
        print(f"--- {cls['id']}: {len(hits)} in {len(shapes)} shape(s) -> {cls.get('verdict', 'gap')}")
        for sc, right in shapes[:6]:
            print(f"      {sc}: {right}")
        if len(shapes) > 6:
            print(f"      ... and {len(shapes) - 6} more distinct answers -- check these are one cause")
        print()

    unclaimed = [i for i, ids in claimed_by.items() if not ids]
    contested = {i: ids for i, ids in claimed_by.items() if len(ids) > 1}
    print(f"=== claimed by exactly one class: {len(items) - len(unclaimed) - len(contested)}")
    print(f"=== claimed by more than one class: {len(contested)}")
    for i, ids in list(contested.items())[:10]:
        print(f"    {items[i]['path'][:70]}\n        {ids}")
    print(f"=== unclaimed: {len(unclaimed)}")
    seen = set()
    for i in unclaimed:
        key = (items[i]["scenario"], items[i]["right"][:70])
        if key in seen:
            continue
        seen.add(key)
        print(f"    {items[i]['scenario']:28} {items[i]['path'][:66]}")
        print(f"        right: {items[i]['right'][:110]}")

    # Not a test runner: a non-zero exit says triage is not ready to record, which is the
    # question this tool exists to answer.
    return 1 if (unclaimed or contested) else 0


if __name__ == "__main__":
    sys.exit(main())
