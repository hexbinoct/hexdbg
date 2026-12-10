"""Structural diff plus adjudication.

ROADMAP 6.1: "Divergence is a triage item, not automatically a bug — record an
adjudication per divergence." So the harness never decides on its own that a difference is
a defect. It reports divergences, and each one is either matched to a recorded human
judgement or surfaced as untriaged. A run is green when nothing is untriaged, not when
nothing differs.
"""

from __future__ import annotations

import hashlib
import json
import re
from pathlib import Path
from typing import Any

MISSING = object()


def _fmt(value: Any) -> str:
    if value is MISSING:
        return "<absent>"
    if isinstance(value, (dict, list)):
        return json.dumps(value, sort_keys=True)[:200]
    return repr(value)


def _label(item: Any, index: int) -> str:
    """Index a list element, tagging it with its name when it has one.

    Elements are still compared positionally — ordering is part of what a debugger gets
    right or wrong, so aligning by name would hide a reordering bug. The name is only
    added to the path so a divergence says *what* differed (`variables[1:person]`) and so
    adjudication rules can be written against something more durable than an index.
    """
    if isinstance(item, dict):
        name = item.get("name")
        if isinstance(name, str) and name:
            return f"{index}:{name}"
    return str(index)


# Lists under these keys carry an identity, so two arms listing different identities are
# describing different sets rather than disagreeing about a value. For members that is
# `name`; for `stops` it is `marker` — which declared line the debugger stopped at. Both
# are identities in the sense that matters: pairing two elements that do not share one
# produces a comparison about nothing.
#
# `frames` and `breakpoints` are deliberately absent. A frame's `name` is a rendered
# display string, not an identity, and two correct debuggers format it differently;
# aligning on it would stop a frame's `line` and `source` being compared at all.
IDENTITY = {"variables": "name", "children": "name", "scopes": "name", "stops": "marker"}

MAX_NAMES = 10

# A pointer-sized integer is the one kind of value whose *magnitude* is evidence when its
# digits are not. A code address, a method handle, a delegate's entry point differ in every
# process, so no fingerprint of the digits matches twice and such rows were judged by path
# rules ("an address differs between runs"). A rule ignores values, and so it also blessed
# an arm that shows the address cut to its low 32 bits: netcoredbg prints `nint` and `nuint`
# through `int*`, and on win-x64 its 0x5d2d543e sat beside hexdbg's and sharpdbg's
# 0x7ffd5d2d543e under an `expected` rule whose note said both arms read the field the same
# way (found 2026-11-13). An address that moved is still an address: on a 64-bit target both
# sides are above 2^32, or (the same truncating arm on two runtimes) both below. One side
# below and the other above is never "it moved".
#
# So a value row of a node either arm types as pointer-sized, whose two values are non-zero
# decimal integers in different width classes, is marked: `triage` lets no rule judge it,
# and its fingerprint is taken on the two classes instead of the digits, so the row can be
# recorded once as an entry -- which matches again in the next process, and stops matching
# the day the arm shows the whole value (the row is then an address that moved, and the
# rule's). Zero has no class: a field one arm finds unset is a different disagreement.
POINTER_SIZED = {"IntPtr", "UIntPtr", "nint", "nuint"}
NARROW = "<pointer-sized: non-zero, fits in 32 bits>"
WIDE = "<pointer-sized: needs more than 32 bits>"


def _is_pointer_sized(node: Any) -> bool:
    return isinstance(node, dict) and node.get("type") in POINTER_SIZED


def width_class(value: Any) -> str | None:
    """NARROW or WIDE for a non-zero decimal integer string, None for anything else."""
    if not isinstance(value, str) or not re.fullmatch(r"-?\d+", value):
        return None
    number = int(value)
    if number == 0:
        return None
    return NARROW if -(1 << 31) <= number < (1 << 32) else WIDE


def _all_named(items: list, key: str) -> bool:
    return all(isinstance(item, dict) and isinstance(item.get(key), str) and item[key]
               for item in items)


def _names(names: list[str]) -> str:
    shown = ", ".join(names[:MAX_NAMES])
    extra = len(names) - MAX_NAMES
    return f"{shown} (+{extra} more)" if extra > 0 else shown


def _membership(mine: list[str], theirs: list[str]) -> str:
    exclusive = sorted(set(mine) - set(theirs))
    detail = f"only here: {_names(exclusive)}" if exclusive else _names(mine)
    return f"{len(mine)} members; {detail}"


def _diff_named_list(left: list, right: list, path: str, key: str) -> list[dict]:
    """Diff two lists of identified elements without inventing pairings.

    Positional descent is right when both arms produced the same members: ordering is part
    of what a debugger gets right, so `variables[1]` really is comparable to `variables[1]`
    and a reordering must not be hidden by aligning on name.

    It is wrong the moment the members themselves differ. netcoredbg expands a
    `List<string>` into `_items, _size, _version, ...` while sharpdbg shows a collection
    view `[0], [1], Raw View`; descending positionally through that pairs `_size` with
    `[1]` and reports `2` vs `"beta"` as a value disagreement between two nodes that have
    nothing to do with each other. One structural difference became forty bogus ones, and
    each was noise that had to be triaged by hand.

    So: report the structural difference once, then descend only where the pairing is
    credible — the indices whose identities agree. A member present in both at the same
    position still gets its values compared; a member only one arm has is accounted for by
    the single `members` divergence rather than by whatever happened to sit opposite it.

    The same reasoning reaches `stops`, keyed on `marker`. A step script can walk onto a
    breakpoint the run had not reached yet — netcoredbg steps straight past a property
    getter and lands two statements further on — and that arm then captures fewer stops.
    Descending positionally through that compares `before_loop` against `call_local`: one
    real behavioural difference reported as a wall of unrelated ones.
    """
    names_left = [item[key] for item in left]
    names_right = [item[key] for item in right]
    out = []

    if names_left != names_right:
        if sorted(names_left) == sorted(names_right):
            out.append({"path": path, "kind": "order",
                        "left": _names(names_left), "right": _names(names_right)})
        else:
            out.append({"path": path, "kind": "members",
                        "left": _membership(names_left, names_right),
                        "right": _membership(names_right, names_left)})

    for i in range(min(len(left), len(right))):
        if names_left[i] == names_right[i]:
            out += diff(left[i], right[i], f"{path}[{_label(left[i], i)}]")
    return out


def diff(left: Any, right: Any, path: str = "", identity: str | None = None) -> list[dict]:
    """Every place two normalised captures disagree, as a flat list."""
    if isinstance(left, dict) and isinstance(right, dict):
        out = []
        pointer = _is_pointer_sized(left) or _is_pointer_sized(right)
        for key in sorted(set(left) | set(right)):
            found = diff(left.get(key, MISSING), right.get(key, MISSING), f"{path}.{key}",
                         identity=IDENTITY.get(key))
            if pointer and key in ("value", "result") and found:
                widths = [width_class(left.get(key)), width_class(right.get(key))]
                if None not in widths and widths[0] != widths[1]:
                    found[0]["widths"] = widths
            out += found
        return out

    if isinstance(left, list) and isinstance(right, list):
        if identity and _all_named(left, identity) and _all_named(right, identity):
            return _diff_named_list(left, right, path, identity)

        out = []
        if len(left) != len(right):
            out.append(
                {
                    "path": path,
                    "kind": "length",
                    "left": f"{len(left)} items",
                    "right": f"{len(right)} items",
                }
            )
        for i in range(min(len(left), len(right))):
            out += diff(left[i], right[i], f"{path}[{_label(left[i], i)}]")
        return out

    if left is MISSING or right is MISSING or left != right:
        return [{"path": path or ".", "kind": "value", "left": _fmt(left), "right": _fmt(right)}]
    return []


def self_check(capture: dict) -> list[dict]:
    """Where one capture disagrees with itself: a set whose response says one value and
    whose read-back says another, both having succeeded.

    The differ compares arms, and cannot see a disagreement every arm shares: netcoredbg's
    response to a property set carries the value from *before* the assignment on .NET 10
    and on .NET 9 alike, so the runtime axis was silent and the finding was read off a
    capture by hand. This is the one check in the harness that is not differential, and
    it is deliberately narrow: two answers from the same adapter to the same question, a
    moment apart, that ought to be the same string. Its findings are judged through the
    same store as everything else, under a pair name that says whose word is against
    whose, so a known disagreement is recorded once rather than failing every run.
    """
    found: list[dict] = []
    for index, stop in enumerate(capture.get("stops") or []):
        for key, step in (stop.get("set") or {}).items():
            readback = step.get("readback") or {}
            if not (step.get("success") and readback.get("success")):
                continue
            if step.get("value") != readback.get("value"):
                found.append({
                    "path": f".stops[{index}].set.{key}",
                    "kind": "self",
                    "left": _fmt(step.get("value")),
                    "right": _fmt(readback.get("value")),
                })
    return found


def path_matches(path: str, pattern: str) -> bool:
    """Glob match where `*` is the only metacharacter.

    Deliberately not `fnmatch`: every path segment here contains brackets
    (`variables[1:person]`), and `fnmatch` reads `[...]` as a character class, so a rule
    like `*.children[*:TargetSite]*` silently matches nothing. A rule that matches nothing
    looks exactly like a rule that is not needed, which is the worst possible failure for
    an adjudication file — so brackets are literal here and `*` is the only wildcard.
    """
    parts = [re.escape(part) for part in pattern.split("*")]
    return re.fullmatch(".*".join(parts), path, flags=re.DOTALL) is not None


def fingerprint(divergence: dict, pair: str) -> str:
    """Stable id for a divergence, so an adjudication survives re-runs.

    Keyed on the pair, the path and both values: if the values change, the old judgement
    should not silently keep applying to a different disagreement.

    A pointer-sized row whose sides are in different width classes (`widths`, set by
    `diff`) is keyed on the classes instead: the digits are a process's addresses and
    never repeat, the classes do, and they change when the truncating arm stops truncating.
    """
    left, right = divergence.get("widths") or (divergence["left"], divergence["right"])
    raw = "|".join(
        [pair, divergence["path"], divergence["kind"], left, right]
    )
    return hashlib.sha256(raw.encode("utf-8")).hexdigest()[:16]


class Adjudications:
    """Recorded judgements: exact ones keyed by fingerprint, plus path-pattern rules.

    Two kinds, because one kind is not enough:

    * **entries** are keyed on the fingerprint, which includes both values. That is the
      right default — if a value changes, the old judgement should stop applying rather
      than silently cover a different disagreement.
    * **rules** match the path with a glob and ignore values. They exist because some
      divergences are *inherently* value-unstable: a native handle inside a `System.Type`,
      or the raw bytes behind an `Exception`'s stack trace, differ on every run, so a
      fingerprint for them would never match twice and could never be triaged away.

    Rules are the more dangerous of the two — a broad pattern hides real divergences — so
    they are written by hand, with a note saying why, rather than generated by `--accept`.
    """

    def __init__(self, path: Path):
        self.path = path
        self.entries: dict[str, dict] = {}
        self.rules: list[dict] = []
        # What this store was asked, so that afterwards it can say what it was never
        # asked about: an entry no divergence matched under a pairing that was compared
        # is stale -- the disagreement it judged no longer happens.
        self.pairs_seen: set[str] = set()
        self.matched_entries: set[str] = set()
        self.matched_rules: set[int] = set()
        if path.is_file():
            raw = json.loads(path.read_text(encoding="utf-8"))
            if isinstance(raw, dict) and ("entries" in raw or "rules" in raw):
                self.entries = raw.get("entries", {})
                self.rules = raw.get("rules", [])
            else:  # older flat {fingerprint: entry} file
                self.entries = raw

    def seen(self, pair: str) -> None:
        """Note that a pairing was compared, divergences or not.

        Called by whoever runs the comparison, not by `triage`: a pairing with nothing
        to triage never reaches the store, and that is exactly the pairing whose entries
        are all stale.
        """
        self.pairs_seen.add(pair)

    def verdict(self, key: str) -> dict | None:
        entry = self.entries.get(key)
        if entry is not None:
            self.matched_entries.add(key)
        return entry

    def rule_for(self, path: str, pair: str = "") -> dict | None:
        """First rule whose path pattern matches — and whose `pair` pattern does too.

        A rule may carry an optional `pair` glob. Without one it applies to every arm
        pairing in the scenario, which is rarely what a rule means: "sharpdbg never
        populates `namedVariables`" is a fact about one implementation, and a path-only
        rule for it would also suppress a genuine `namedVariables` divergence between the
        two netcoredbg arms. Entries are already keyed on the pair; rules were not, and
        that asymmetry was a way for a broad rule to hide a real difference.
        """
        for index, rule in enumerate(self.rules):
            if not path_matches(path, rule["pattern"]):
                continue
            if "pair" in rule and not path_matches(pair, rule["pair"]):
                continue
            self.matched_rules.add(index)
            return rule
        return None

    def stale(self) -> dict:
        """What nothing matched, among what could have been matched.

        An entry is keyed on both values, so a fixed gap or a re-ported scenario leaves
        its old entries behind: they match nothing, fail nothing, and sit under a note
        that no longer describes anything. A rule that matches nothing looks exactly like
        a rule that is not needed, which is the worst failure for an adjudication file.
        Neither is visible in a green run, which is why this exists.

        Only pairings this store was asked about count. An entry under a pairing the run
        never compared -- an arm that was unavailable, a self-check that found nothing to
        say -- is not stale, it is unjudged, and is reported as such rather than counted.
        `flaky` entries are recorded *because* they match only sometimes, so they are
        listed apart and never counted stale. Everything else is a single run's view:
        an entry that only ever matches on the other platform is stale here and current
        there, so the report says which pairings it saw and leaves pruning to a person,
        or to a tool that has seen every platform's captures (`difftest.stale`).
        """
        entries, flaky = [], []
        unjudged_pairs: set[str] = set()
        for key, entry in self.entries.items():
            if key in self.matched_entries:
                continue
            pair = entry.get("pair", "")
            if pair not in self.pairs_seen:
                unjudged_pairs.add(pair)
                continue
            (flaky if entry.get("verdict") == "flaky" else entries).append((key, entry))
        rules = []
        for index, rule in enumerate(self.rules):
            if index in self.matched_rules:
                continue
            pair = rule.get("pair")
            if pair is None or any(path_matches(seen, pair) for seen in self.pairs_seen):
                rules.append((index, rule))
        return {"entries": entries, "flaky": flaky, "rules": rules,
                "unjudged_pairs": sorted(unjudged_pairs)}

    def prune(self, keys) -> int:
        """Drop entries by key; returns how many were there to drop."""
        before = len(self.entries)
        for key in keys:
            self.entries.pop(key, None)
        return before - len(self.entries)

    def record(self, key: str, divergence: dict, pair: str, verdict: str, note: str) -> None:
        # What the key was taken on, so the file says what the entry will match: for a
        # width-class row that is the two classes, not one process's digits.
        left, right = divergence.get("widths") or (divergence["left"], divergence["right"])
        self.entries[key] = {
            "pair": pair,
            "path": divergence["path"],
            "left": left,
            "right": right,
            "verdict": verdict,
            "note": note,
        }

    def add_rule(self, pattern: str, pair: str, verdict: str, note: str) -> None:
        """Add a path rule, scoped to one arm pairing, unless an identical one exists."""
        rule = {"pattern": pattern, "pair": pair, "verdict": verdict, "note": note}
        if rule not in self.rules:
            self.rules.append(rule)

    def save(self) -> None:
        self.path.parent.mkdir(parents=True, exist_ok=True)
        payload = {"rules": self.rules, "entries": self.entries}
        self.path.write_text(
            json.dumps(payload, indent=2, sort_keys=True) + "\n", encoding="utf-8"
        )


def paths_of(capture: Any, path: str = "", into: set[str] | None = None) -> set[str]:
    """Every path the differ could name in a capture, labelled as the differ labels them.

    A divergence path is a location, and an entry whose location no capture has any
    more -- a `.breakpoints[0]` in a scenario whose initial set was removed by a re-port
    -- is stale for a reason that does not depend on which platform is looking. That is
    a stronger statement than "nothing matched it here", so the report makes it
    separately. Not a parser of paths: a frame's name can hold brackets and dots, so
    the set is built by walking the capture the way `diff` does.
    """
    if into is None:
        into = set()
    into.add(path or ".")
    if isinstance(capture, dict):
        for key, value in capture.items():
            paths_of(value, f"{path}.{key}", into)
    elif isinstance(capture, list):
        for index, item in enumerate(capture):
            paths_of(item, f"{path}[{_label(item, index)}]", into)
    return into


MAX_PATHS = 4


def report_stale(store: Adjudications, label: str, captures: list | None = None) -> int:
    """Print one store's stale report, grouped the way triage was done: one note, one
    class. With the run's captures, says which entries name a path none of them has.
    Returns the number of stale (prunable) entries."""
    found = store.stale()
    entries, flaky, rules = found["entries"], found["flaky"], found["rules"]
    total = len(store.entries)
    known: set[str] = set()
    for capture in captures or []:
        paths_of(capture, into=known)
    gone = sum(1 for _key, entry in entries if captures and entry.get("path") not in known)
    print(f"\n{label}: {len(entries)} stale of {total} entries, "
          f"{len(rules)} stale of {len(store.rules)} rules"
          + (f"; {gone} name a path no capture has" if captures else "")
          + (f"; {len(flaky)} flaky entries unmatched (never stale)" if flaky else ""))
    if found["unjudged_pairs"]:
        print("  not compared here, so not judged: " + ", ".join(found["unjudged_pairs"]))

    classes: dict[tuple, list[str]] = {}
    for _key, entry in entries:
        classes.setdefault((entry.get("verdict"), entry.get("pair"), entry.get("note", "")),
                           []).append(entry.get("path", ""))
    for (verdict, pair, note), paths in sorted(classes.items(), key=lambda c: -len(c[1])):
        missing = sum(1 for path in paths if path not in known) if captures else 0
        where = f", {missing} at a path no capture has" if missing else ""
        print(f"  [{verdict}] {len(paths)} under {pair}{where}: {note}")
        for path in paths[:MAX_PATHS]:
            mark = "  (path gone)" if captures and path not in known else ""
            print(f"      {path}{mark}")
        if len(paths) > MAX_PATHS:
            print(f"      (+{len(paths) - MAX_PATHS} more)")
    for index, rule in rules:
        scope = rule.get("pair", "every pairing")
        print(f"  rule {index} [{rule.get('verdict')}] {rule['pattern']} under {scope}: "
              f"{rule.get('note', '')}")
    return len(entries)


def triage(divergences: list[dict], pair: str, adjudications: Adjudications) -> dict:
    """Split divergences into already-judged and needing-triage."""
    judged, untriaged = [], []
    for divergence in divergences:
        key = fingerprint(divergence, pair)
        entry = dict(divergence, key=key)
        # A rule ignores values, which is exactly how a truncated address was blessed as
        # one that moved; a width-class row is judged by an entry or not at all.
        verdict = adjudications.verdict(key)
        if verdict is None and divergence.get("widths"):
            # An entry recorded on the digits still holds while they do: a constant the
            # corpus pins (shapes' wideNint), where the digits are the better key.
            exact = {k: v for k, v in divergence.items() if k != "widths"}
            verdict = adjudications.verdict(fingerprint(exact, pair))
        elif verdict is None:
            verdict = adjudications.rule_for(divergence["path"], pair)
        if verdict is None:
            untriaged.append(entry)
        else:
            judged.append(dict(entry, verdict=verdict["verdict"], note=verdict.get("note", "")))
    return {"judged": judged, "untriaged": untriaged}
