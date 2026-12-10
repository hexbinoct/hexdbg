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
import contextlib
import json
import os
import platform
import re
import subprocess
import sys
import time
from datetime import datetime, timezone
from pathlib import Path

from . import adapters, diffing, normalize
from .capture import run_scenario

HERE = Path(__file__).resolve().parent.parent


CORPUS_BUILD_LOCK = HERE / "corpus" / ".build.lock"


@contextlib.contextmanager
def corpus_build_lock():
    """Hold the lock every corpus build takes, across processes, for the block.

    The same file and the same kind of lock as the engine's and the adapter's live tests
    (`hexdbg/crates/engine/tests/common/build.rs`, Rust's `File::lock`): `flock` on Unix, a
    byte-range lock on Windows, which conflicts with the whole-file `LockFileEx` Rust takes.
    Two `dotnet build`s of one project write the same `obj/` and `bin/` together, and one
    fails or launches a dll whose `.deps.json` is still being written; with the lock,
    difftest can run beside `cargo test`.
    """
    fd = os.open(CORPUS_BUILD_LOCK, os.O_RDWR | os.O_CREAT, 0o644)
    try:
        if os.name == "nt":
            import msvcrt
            # `LK_LOCK` gives up after ten tries a second apart; a build can take minutes.
            while True:
                os.lseek(fd, 0, os.SEEK_SET)
                try:
                    msvcrt.locking(fd, msvcrt.LK_NBLCK, 1)
                    break
                except OSError:
                    time.sleep(0.2)
            try:
                yield
            finally:
                os.lseek(fd, 0, os.SEEK_SET)
                msvcrt.locking(fd, msvcrt.LK_UNLCK, 1)
        else:
            import fcntl
            fcntl.flock(fd, fcntl.LOCK_EX)
            try:
                yield
            finally:
                fcntl.flock(fd, fcntl.LOCK_UN)
    finally:
        os.close(fd)


def build(project: Path, framework: str) -> Path:
    """dotnet build the corpus program, return the built dll. Under `corpus_build_lock`."""
    with corpus_build_lock():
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

    # The initial set and every re-send in `breakpoint_changes` name their lines by
    # marker; both are resolved here, the same way.
    declared = list(scenario["breakpoints"])
    for change in scenario.get("breakpoint_changes", []) or []:
        declared += change.get("breakpoints", [])
    declared += (scenario.get("while_running") or {}).get("breakpoints") or []
    for breakpoint in declared:
        if "line" in breakpoint:
            continue
        name = breakpoint["marker"]
        if name not in markers:
            known = ", ".join(sorted(markers)) or "(none)"
            raise RuntimeError(
                f"{source.name}: no `// BREAK: {name}` marker; found: {known}"
            )
        breakpoint["line"] = markers[name]


PLATFORM = f"{sys.platform}-{platform.machine()}"


def report_pair(result: dict, pair: str, store, args, left_name: str = "baseline",
                right_name: str = "here") -> int:
    """Print one pairing's triage and apply any --accept, returning its exit code.

    Shared by both axes -- arm-vs-arm and platform-vs-platform -- so that a divergence is
    reported, accepted and counted the same way whichever question produced it.
    """
    divergences = result["judged"] + result["untriaged"]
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
        print(f"      {left_name}: {item['left']}")
        print(f"      {right_name}: {item['right']}")
        if item.get("widths"):
            # Not "an address that differs between runs": one side fits in 32 bits and the
            # other does not. No rule judges it; an entry is keyed on the two classes.
            print("      pointer-sized, and only one side fits in 32 bits: judged by width "
                  "class, by an entry, never by a rule")
        if not args.accept:
            continue
        if args.accept_only and not any(diffing.path_matches(item["path"], glob)
                                        for glob in args.accept_only):
            continue
        # Two causes can share a path shape and differ only in what an arm answered --
        # `error: 0xADDR` against no message at all -- so a value glob can narrow a class
        # where a path glob cannot. Same matcher, applied to the rendered value.
        # A width-class row is keyed on its two classes, not on a process's digits, so
        # that is what a value glob selects it by: --accept-left "<pointer-sized*".
        shown_left, shown_right = item.get("widths") or (str(item["left"]), str(item["right"]))
        if args.accept_left and not diffing.path_matches(shown_left, args.accept_left):
            continue
        if args.accept_right and not diffing.path_matches(shown_right, args.accept_right):
            continue
        # The same path and values can appear under two pairings for two different reasons
        # (a frame count that is a runtime difference on one axis and a pool-thread frame
        # on another), and a note written for one is wrong on the other.
        if args.accept_pair and not diffing.path_matches(pair, args.accept_pair):
            continue
        accepted += 1
        if not args.as_rule:
            store.record(item["key"], item, pair, args.verdict, args.accept)

    if args.accept and args.as_rule and accepted:
        store.add_rule(args.accept_only[0], pair, args.verdict, args.accept)

    if result["untriaged"]:
        remaining = len(result["untriaged"]) - accepted
        if accepted:
            kind = "rule" if args.as_rule else "adjudication(s)"
            print(f"  -> recorded {accepted} divergence(s) as {args.verdict!r} ({kind})")
        if remaining:
            print(f"  -> {remaining} still untriaged")
            return 1
    return 0


def dump_captures(normalised: list, dump_dir: Path, scenario_name: str,
                  func_eval: dict | None = None) -> None:
    """Write each normalised capture, plus a note of where it was taken.

    The metadata is what makes a dump usable as a *baseline* rather than just as something
    to read: a capture on its own cannot say which platform produced it, and comparing two
    of them without knowing that is how you end up attributing a macOS/Windows difference
    to a debugger.
    """
    # One directory per scenario. A flat dump silently overwrites: every scenario writes
    # `netcoredbg_net10.0.json`, so `--dump d scenarios/*.json` used to leave only the last
    # one, and a baseline built from it would compare the wrong programs.
    dump_dir = dump_dir / scenario_name
    dump_dir.mkdir(parents=True, exist_ok=True)
    for name, data in normalised:
        out = dump_dir / (name.replace("/", "_") + ".json")
        out.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
        print(f"  dumped {out}")
    meta = {
        "scenario": scenario_name,
        "platform": PLATFORM,
        "taken": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "arms": [name for name, _ in normalised],
        # The runtime patches the debuggee could have run on. A crossdiff between two
        # machines on different patches sees CoreLib frames at different lines and cannot
        # tell that from a platform difference unless the archive says (2026-09-05: the
        # office box ran 10.0.1, the Mac 10.0.11, and the report could only guess).
        "runtimes": installed_runtimes(),
    }
    # Which func-eval mode each hexdbg arm ran in (`HexDbg.func_eval`): the oracles always
    # run code in the debuggee to show a value, hexdbg only as its setting says, and a
    # capture alone cannot tell which it was. Absent from dumps taken before the setting.
    if func_eval:
        meta["func_eval"] = func_eval
    (dump_dir / "_meta.json").write_text(json.dumps(meta, indent=2) + "\n", encoding="utf-8")


def installed_runtimes() -> list[str]:
    """`Microsoft.NETCore.App` versions `dotnet --list-runtimes` reports, sorted."""
    try:
        out = subprocess.run(["dotnet", "--list-runtimes"], capture_output=True, text=True,
                             timeout=30).stdout
    except (OSError, subprocess.SubprocessError):
        return []
    found = re.findall(r"^Microsoft\.NETCore\.App (\S+)", out, flags=re.MULTILINE)
    return sorted(set(found), key=lambda v: [int(p) if p.isdigit() else p
                                             for p in re.split(r"[.\-]", v)])


def diff_against_baseline(normalised: list, baseline_dir: Path, store, scenario_name: str,
                          args) -> int:
    """Diff each arm against the SAME arm captured on another platform.

    The arm-vs-arm axis asks whether two debuggers agree. This asks something the other
    axis structurally cannot: whether one debugger answers the same way on two platforms.
    Running the suite on macOS and on Windows proves each arm is self-consistent *there*;
    it says nothing about whether netcoredbg answers differently on the two, because both
    arms would have moved together and still agreed.

    Divergences here are judged in their own adjudications file. A platform difference is a
    different question from an arm difference and mixing them would let a note written
    about one silently cover the other.
    """
    # Accept either the run's dump root or the scenario's own directory inside it.
    if not (baseline_dir / "_meta.json").is_file() and (baseline_dir / scenario_name).is_dir():
        baseline_dir = baseline_dir / scenario_name
    meta_path = baseline_dir / "_meta.json"
    meta = json.loads(meta_path.read_text(encoding="utf-8")) if meta_path.is_file() else {}
    there = meta.get("platform", baseline_dir.name)
    if meta.get("scenario") and meta["scenario"] != scenario_name:
        raise RuntimeError(
            f"baseline in {baseline_dir} is for scenario {meta['scenario']!r}, "
            f"not {scenario_name!r} — comparing them would be meaningless"
        )
    if there == PLATFORM:
        print(f"\n  NOTE baseline was taken on {there}, the platform running now. This "
              f"compares a capture against itself and can only find nondeterminism.")

    exit_code = 0
    compared = 0
    for name, data in normalised:
        path = baseline_dir / (name.replace("/", "_") + ".json")
        if not path.is_file():
            print(f"\n===== {name}: no baseline in {baseline_dir} =====")
            continue
        compared += 1
        baseline = json.loads(path.read_text(encoding="utf-8"))
        pair = f"{name} on {there} vs {PLATFORM}"
        store.seen(pair)
        print(f"\n===== {pair} =====")
        result = diffing.triage(diffing.diff(baseline, data), pair, store)
        exit_code |= report_pair(result, pair, store, args, there, PLATFORM)
    if not compared:
        print(f"\n  no arm in {baseline_dir} matched this run; nothing compared")
        return 1
    return exit_code


def run_one(args, scenario_arg: str) -> int:
    scenario_path = Path(scenario_arg).resolve()
    scenario = json.loads(scenario_path.read_text(encoding="utf-8"))
    project = (scenario_path.parent / scenario["project"]).resolve()
    resolve_breakpoints(scenario, project)

    arms = scenario["arms"]
    names = arm_names(scenario)
    captures = []
    print(f"scenario  : {scenario['name']}")
    print(f"project   : {project}")
    print(f"arms      : {', '.join(names)}")
    print(f"breaks    : {', '.join(str(b['line']) + ' (' + b.get('marker', 'line') + ')' for b in scenario['breakpoints'])}")
    print()

    if args.from_dump:
        normalised, missing = load_dump(Path(args.from_dump), scenario, arms)
        print(f"  re-diffing {len(normalised)} capture(s) from {args.from_dump}; nothing was launched")
        for name in missing:
            # An archive dumped before an arm existed (the other machines' archives, until
            # each re-dumps with `hexdbg-always/net10.0`) says what its other arms matched;
            # the absent arm is an arm that was unavailable, and the exit code says so.
            print(f"  NOTE no capture for {name} in {Path(args.from_dump) / scenario['name']}: "
                  f"its pairings are not compared from this dump (unavailable)")
        code = diff_and_triage(args, scenario_path, scenario, normalised)
        return max(code, 2) if missing else code

    func_eval: dict = {}
    for arm, name in zip(arms, names):
        adapter = adapters.get(arm["adapter"])
        reason = adapter.available()
        if reason:
            print(f"SKIP {name}: {reason}")
            return 2
        dll = build(project, arm["framework"])
        # The arm entry rides along as `_arm`, so an arm can carry its own knobs (hexdbg's
        # `func_eval`) without the scenario's other arms seeing them.
        scoped = dict(scenario, target=arm["framework"], _known_messages=set(), _arm=arm,
                      _adapter_label=name.split("/")[0])
        if isinstance(adapter, adapters.HexDbg):
            func_eval[name] = adapter.func_eval(scoped)
        capture = run_scenario(adapter, scoped, str(dll), str(project))
        captures.append((name, capture.data))

        stops = len(capture.data["stops"])
        errors = capture.data["errors"]
        exited = capture.data.get("exited_before_stop", False)
        # A program that ended before a stop it owed is an answer the capture recorded,
        # not a failure of the capture -- the differ sees it as `.exited_before_stop`.
        # `PROBLEM` is for a run with nothing at all to compare, or an error.
        if errors or not (stops or exited):
            status = "PROBLEM"
        elif exited:
            status = "exited"
        else:
            status = "ok"
        detail = ", program exited before a stop it owed" if exited else ""
        mode = func_eval.get(name)
        mode = f" (funcEval {mode})" if mode else ""
        print(f"  {status:8} {name}{mode}: {stops} stop(s){detail}")
        for err in errors:
            print(f"           {err['where']}: {err['error']}")
        for line in capture.data.get("log_tail", [])[-5:]:
            print(f"           | {line}")

    normalised = [
        (name, normalize.normalize(normalize.capture_key(data), data.get("target")))
        for name, data in captures
    ]

    if args.dump:
        dump_captures(normalised, Path(args.dump), scenario["name"], func_eval)

    if args.show_captures:
        for name, data in normalised:
            text = json.dumps(data, indent=2)
            print(f"\n----- capture: {name} ({len(text)} bytes) -----")
            print(text[:8000])
            if len(text) > 8000:
                print(f"... truncated at 8000 of {len(text)} bytes; use --dump for all of it")

    return diff_and_triage(args, scenario_path, scenario, normalised)


def arm_names(scenario: dict) -> list[str]:
    """Every arm's name (`adapters.arm_name`), in the scenario's order, checked.

    Two arms under one name would write one dump file and be judged as one pairing, so
    that is refused rather than resolved: two hexdbg arms in one scenario must differ in
    framework or in func-eval mode.
    """
    names = [adapters.arm_name(arm, scenario) for arm in scenario["arms"]]
    dupes = sorted({n for n in names if names.count(n) > 1})
    if dupes:
        raise RuntimeError(f"two arms are named {', '.join(dupes)}; an arm's name keys its "
                           f"dump and its judgements, so each must be unique")
    return names


def load_dump(dump_dir: Path, scenario: dict, arms: list) -> tuple[list, list[str]]:
    """The normalised captures a previous `--dump` wrote, in the scenario's arm order,
    and the names of the arms the dump has no capture for.

    Triage is per-class work and each class is one `--accept`; relaunching every arm for
    every class is minutes per note. A dump is the run's own normalised output, so
    re-diffing it records exactly what that run would have. Entries are keyed on values,
    so one recorded from a stale dump simply never matches; the next live run is the check.

    An arm the dump lacks is returned by name rather than raised: an archive taken before
    the arm was added still answers for the others, and the caller says which arm it could
    not compare. The base arm is the exception -- every pairing is against it.
    """
    dump_dir = dump_dir / scenario["name"]
    out, missing = [], []
    for arm, name in zip(arms, arm_names(scenario)):
        path = dump_dir / (name.replace("/", "_") + ".json")
        if not path.is_file():
            if not out:
                raise RuntimeError(f"no capture for the base arm {name} in {dump_dir}; "
                                   f"run with --dump first")
            missing.append(name)
            continue
        out.append((name, load_capture(path)))
    return out, missing


def load_capture(path: Path) -> dict:
    """A dumped capture, normalised again with today's rules.

    A dump is normalised output, and the normaliser is idempotent on it, so this changes
    nothing for an archive taken under the current rules. It matters when a rule is
    added: the escaped-CRLF fold of 2026-09-05 was found by a crossdiff over archives
    that already existed, and without this every fix to `normalize.py` would wait for
    both machines to re-capture before the archives stopped diverging on the old spelling.
    """
    return normalize.normalize(json.loads(path.read_text(encoding="utf-8")))


def diff_and_triage(args, scenario_path: Path, scenario: dict, normalised: list) -> int:
    # One arm is still diffable when there is a baseline to diff it against: the platform
    # axis compares an arm with itself, so it needs one arm, not two.
    if len(normalised) < 2 and not args.baseline:
        print("\nonly one arm captured; nothing to diff")
        return 1

    adjudications_path = Path(args.adjudications) if args.adjudications else (
        scenario_path.parent / "adjudications" / f"{scenario['name']}.json"
    )
    store = diffing.Adjudications(adjudications_path)
    # A platform difference is a different question from an arm difference, so it gets its
    # own file. Sharing one would let a note written about two debuggers disagreeing
    # silently cover one debugger disagreeing with itself across platforms.
    platform_store = diffing.Adjudications(
        scenario_path.parent / "adjudications" / "platform" / f"{scenario['name']}.json"
    )

    exit_code = 0
    base_name, base_data = normalised[0]
    # Every pairing is judged by its own entries only. `hexdbg-always/net10.0` beside
    # `hexdbg/net10.0` answers many rows word for word as the default arm does, and those
    # rows are recorded again under its own pairing, class by class: a judgement written
    # about one func-eval mode does not cover the other (a row `always` should have moved
    # and did not is exactly what the arm is there to show).
    for name, data in normalised[1:]:
        pair = f"{base_name} vs {name}"
        store.seen(pair)
        print(f"\n===== {pair} =====")
        result = diffing.triage(diffing.diff(base_data, data), pair, store)
        exit_code |= report_pair(result, pair, store, args, base_name, name)

    # Each arm against itself, for the disagreement every arm shares and the differ
    # therefore cannot see. Silent when there is nothing to say.
    for name, data in normalised:
        found = diffing.self_check(data)
        store.seen(f"{name} (self)")
        if not found:
            continue
        pair = f"{name} (self)"
        print(f"\n===== {pair}: a set's response against its read-back =====")
        result = diffing.triage(found, pair, store)
        exit_code |= report_pair(result, pair, store, args, "response", "read-back")

    if args.baseline:
        exit_code |= diff_against_baseline(
            normalised, Path(args.baseline), platform_store, scenario["name"], args)

    if args.accept:
        store.save()
        print(f"\nadjudications written to {adjudications_path}")
        if args.baseline:
            platform_store.save()
            print(f"platform adjudications written to {platform_store.path}")

    if args.stale:
        # This run's view only. An entry recorded on the other platform is stale here
        # and current there, so nothing is pruned from a run; `difftest.stale` prunes,
        # from every platform's captures at once.
        diffing.report_stale(store, f"stale in {adjudications_path.name}",
                             [data for _, data in normalised])
        if args.baseline:
            diffing.report_stale(platform_store, f"stale in platform/{platform_store.path.name}")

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
    parser.add_argument("--from-dump", metavar="DIR",
                        help="re-diff a previous --dump of this scenario instead of launching "
                             "anything; for triaging one class per --accept without paying "
                             "for a capture each time. The next live run is the check.")
    parser.add_argument("--accept", metavar="NOTE",
                        help="record untriaged divergences with this note (see --accept-only)")
    parser.add_argument("--accept-only", metavar="GLOB", action="append",
                        help="with --accept, record only divergences whose path matches GLOB; "
                             "may be repeated, for one cause that shows in several shapes. "
                             "Triage is per-class work: one cause, one note, one verdict. "
                             "Accepting a whole run under a single note is how a real "
                             "divergence gets buried under a plausible sentence.")
    parser.add_argument("--accept-left", metavar="GLOB", default=None,
                        help="with --accept, record only divergences whose left (baseline) value "
                             "matches GLOB; for one path shape carrying two causes")
    parser.add_argument("--accept-right", metavar="GLOB", default=None,
                        help="with --accept, record only divergences whose right value matches GLOB")
    parser.add_argument("--accept-pair", metavar="GLOB", default=None,
                        help="with --accept, record only under arm pairings matching GLOB "
                             "(e.g. '*hexdbg*'); the same path and values under another pairing "
                             "usually have a different cause and deserve their own note")
    parser.add_argument("--verdict", default="expected",
                        help="verdict to record (default: expected). `expected` is the only "
                             "one that blesses a divergence as correct; `flaky` is timing "
                             "noise; `gap` is a real difference where one arm is worse.")
    parser.add_argument("--as-rule", action="store_true",
                        help="record one path rule (pattern = --accept-only, scoped to this "
                             "arm pairing) instead of a fingerprinted entry per divergence. "
                             "For a single cause with many or value-unstable instances.")
    parser.add_argument("--baseline", metavar="DIR",
                        help="a --dump directory taken on another platform. Diffs each arm "
                             "against ITSELF there, which is the one question running the "
                             "suite on both platforms cannot answer: two debuggers that "
                             "both changed behaviour on a platform still agree with each "
                             "other. Judged in adjudications/platform/.")
    parser.add_argument("--stale", action="store_true",
                        help="after triage, list the recorded entries and rules that nothing in "
                             "this run matched, under pairings this run compared. A fixed gap "
                             "or a re-ported scenario leaves its old judgements behind, silent "
                             "in a green run. Report only; `python -m difftest.stale` prunes.")
    parser.add_argument("--adjudications", default=None, help="override adjudications file")
    args = parser.parse_args(argv)

    # Windows consoles default to a code page that cannot print a value from the corpus
    # (the ported Variables test sets a Korean string); a run must not die on its own
    # report.
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(encoding="utf-8", errors="replace")

    if args.as_rule and args.accept_only and len(args.accept_only) != 1:
        parser.error("--as-rule takes exactly one --accept-only pattern: a rule is one pattern")
    if args.as_rule and not args.accept_only:
        parser.error("--as-rule needs --accept-only: a rule without a pattern would match "
                     "every path in the scenario and blind the harness permanently")
    if (args.accept_only or args.as_rule) and not args.accept:
        parser.error("--accept-only/--as-rule only apply with --accept NOTE")
    if (args.accept_left or args.accept_right) and (not args.accept or args.as_rule):
        parser.error("--accept-left/--accept-right apply with --accept NOTE and record entries, not rules")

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
