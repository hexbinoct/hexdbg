"""Break the Phase 1 evaluator's recorded gap class down by expression kind.

Read-only. It keeps the adjudication entries that are (a) on a hexdbg pairing,
(b) `gap`, and (c) carry the Phase 1 evaluator note, pulls the expression out of
each path, and asks what that expression needs before the engine can answer it.
The point is to order EVALUATOR.md's M2-M4 by count rather than by guess.

**The engine's own answer is the evidence, not the note.** A note is a judgement
written on the day it was recorded and it can go out of date while the entry
still matches by value -- `nc-evalarraysindexers`'s `List<T>` index paths are the
recorded example (NEXT.md, 2026-09-06). So the classifier reads an archive of
real captures and uses hexdbg's live refusal message, which names the missing
feature exactly:

  * "... goes through its indexer, a property (get_Item) ..."  -> M4
  * "... it is a property or method, and those are Phase 3"    -> M2
  * "... Phase 1 supports identifiers, field access ..."       -> the catch-all,
    which means the expression was refused on its shape before any member lookup
    happened; a syntax pass then says which constructs it uses.

An expression the archive shows **succeeding** is counted as stale, not as a gap,
and listed so it can be re-triaged.

    python tools/survey_evaluator_gaps.py
    python tools/survey_evaluator_gaps.py --samples
    python tools/survey_evaluator_gaps.py --list M4
    python tools/survey_evaluator_gaps.py --captures captures-osx-arm64

Use an archive no older than the engine (NEXT.md's rule for `--prune` applies
here for the same reason).
"""

from __future__ import annotations

import argparse
import collections
import glob
import json
import os
import re
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)

NOTE_PREFIX = "hexdbg's Phase 1 evaluator does identifiers"
PATH_RE = re.compile(r"^\.stops\[(\d+)\]\.evaluate\.(.*)\.([A-Za-z_]+)$")

CATCH_ALL = "Phase 1 supports identifiers"
INDEXER_RE = re.compile(r"indexing a '([^']+)' goes through its indexer")
PROPERTY_MSG = "it is a property or method"

TOKEN_RE = re.compile(
    r"""
      (?P<ws>\s+)
    | (?P<str>@?"(?:[^"\\]|\\.|"")*")
    | (?P<char>'(?:[^'\\]|\\.)*')
    | (?P<num>\.?\d[\dA-Fa-fxX._]*(?:[uUlLfFdDmM]{0,2})?)
    | (?P<ident>[A-Za-z_@][A-Za-z0-9_]*)
    | (?P<punct>\?\.|\?\[|=>|\?\?|==|!=|<=|>=|&&|\|\||<<|>>|[-+*/%&|^!~<>=?:.,()\[\]{}])
    """,
    re.VERBOSE,
)

KEYWORD_OPS = {"sizeof", "typeof", "nameof", "default", "checked", "unchecked", "new", "as", "is"}
KEYWORD_LITERALS = {"true", "false", "null"}


def tokenize(expr):
    out, i = [], 0
    while i < len(expr):
        m = TOKEN_RE.match(expr, i)
        if not m:
            raise ValueError("cannot tokenize at %d: %r" % (i, expr[i:]))
        i = m.end()
        if m.lastgroup != "ws":
            out.append((m.lastgroup, m.group()))
    return out


def constructs(expr):
    """The C# constructs the expression uses, beyond a bare identifier."""
    toks = tokenize(expr)
    feats = set()
    if any(t == "=>" for _, t in toks):
        feats.add("lambda")
    if any(k in ("str", "char", "num") for k, _ in toks):
        feats.add("literal")
    if any(k == "ident" and t in KEYWORD_LITERALS for k, t in toks):
        feats.add("literal")

    for idx, (kind, text) in enumerate(toks):
        prev = toks[idx - 1] if idx else None
        if kind == "ident":
            if text in KEYWORD_OPS:
                feats.add("keyword:" + text)
            continue
        if kind != "punct":
            continue
        if text == "(":
            if prev and ((prev[0] == "ident" and prev[1] not in KEYWORD_OPS)
                         or (prev[0] == "punct" and prev[1] in (">", "]", ")"))):
                feats.add("call")
            else:
                feats.add("paren")
        elif text in ("[", "?["):
            feats.add("index")
            if text == "?[":
                feats.add("null-conditional")
        elif text == "?.":
            feats.update(("null-conditional", "member"))
        elif text == ".":
            if prev and prev[0] in ("num", "str", "char"):
                feats.add("literal-receiver")
            feats.add("member")
        elif text in ("+", "-", "*", "/", "%", "&", "|", "^", "~", "!", "<<", ">>",
                      "==", "!=", "<=", ">=", "&&", "||", "??"):
            feats.add("operator")
        elif text in ("<", ">"):
            feats.add("angle")
        elif text in ("?", ":"):
            feats.add("conditional")

    if "angle" in feats:
        feats.discard("angle")
        if re.search(r"[A-Za-z_][A-Za-z0-9_]*\s*<[^<>()]*>\s*[(.\[]", expr):
            feats.add("generic-args")
        else:
            feats.add("operator")
    return feats


# ---------------------------------------------------------------------------
# milestones (EVALUATOR.md §5)

MILESTONES = [
    ("M1", "parser: literals, operators, casts, ?:, ??, ?. and ?[ ]"),
    ("M2", "properties"),
    ("M3", "method calls"),
    ("M4", "indexers"),
    ("M5", "lambdas and LINQ"),
    ("M6", "typeof / new / the rest"),
]
ORDER = {name: i for i, (name, _) in enumerate(MILESTONES)}

# WHERE THIS TABLE IS KNOWN TO BE WRONG, measured 2026-09-12.
#
# It classifies on *syntax*, because syntax is all an expression string carries. That is
# right for every row but one: `operator`. A user-defined `operator +` is a **method call**
# and so M3's work, not M1's, and nothing in the text of `testStruct + 1` says which it is
# — it depends on the operand's type. In the current suite that is **168 entries over 42
# expressions**, all in nc-evaluate, all over TestOperators1/2/3, which define every
# operator as a static method. So M1's headline of 1,000 is really about 832, and M3's 767
# is really 935.
#
# Left as it is rather than fudged: the fix is to read the operand's type out of the
# capture (`locals_types` is already here for M4's breakdown) and send an operator over a
# non-primitive operand to M3. Worth doing, and worth doing as its own change with its own
# before-and-after, rather than silently under a milestone that is moving the numbers
# anyway.
CONSTRUCT_MILESTONE = {
    "literal": "M1",
    "operator": "M1",
    "conditional": "M1",
    "paren": "M1",
    "member": "M1",
    "null-conditional": "M1",
    "keyword:sizeof": "M1",
    "keyword:is": "M1",
    "keyword:as": "M1",
    "keyword:checked": "M1",
    "keyword:unchecked": "M1",
    "keyword:default": "M1",
    "keyword:nameof": "M1",
    "property": "M2",
    "call": "M3",
    "generic-args": "M3",
    "literal-receiver": "M3",
    "index": "M4",
    "lambda": "M5",
    "keyword:typeof": "M6",
    "keyword:new": "M6",
}


def closing_milestone(feats):
    """The last milestone the expression waits on."""
    best = "M1"
    for f in feats:
        m = CONSTRUCT_MILESTONE.get(f)
        if m is None:
            return None
        if ORDER[m] > ORDER[best]:
            best = m
    return best


# ---------------------------------------------------------------------------


def collect_entries():
    """expression -> {'entries': n, 'scenarios': set, 'stops': set}"""
    files = sorted(
        glob.glob(os.path.join(ROOT, "scenarios", "adjudications", "*.json"))
        + glob.glob(os.path.join(ROOT, "scenarios", "ported", "adjudications", "*.json"))
    )
    exprs = {}
    off_path = collections.Counter()
    total = 0
    for path in files:
        with open(path, encoding="utf-8") as fh:
            doc = json.load(fh)
        scenario = os.path.basename(path)[:-5]
        for entry in doc.get("entries", {}).values():
            if ("hexdbg" not in entry.get("pair", "")
                    or entry.get("verdict") != "gap"
                    or not entry.get("note", "").startswith(NOTE_PREFIX)):
                continue
            total += 1
            m = PATH_RE.match(entry["path"])
            if not m:
                off_path[entry["path"].split(".")[2].split("[")[0]] += 1
                continue
            stop, expr = int(m.group(1)), m.group(2)
            rec = exprs.setdefault(expr, {"entries": 0, "scenarios": set(), "stops": set()})
            rec["entries"] += 1
            rec["scenarios"].add(scenario)
            rec["stops"].add((scenario, stop))
    return total, exprs, off_path


def live_answer(captures, scenario, stop, expr, cache):
    """hexdbg's own answer for one expression, from an archive of captures."""
    key = (scenario, stop)
    if scenario not in cache:
        path = os.path.join(captures, scenario, "hexdbg_net10.0.json")
        if not os.path.exists(path):
            cache[scenario] = None
        else:
            with open(path, encoding="utf-8") as fh:
                cache[scenario] = json.load(fh)
    doc = cache[scenario]
    if doc is None:
        return None
    stops = doc.get("stops", [])
    if stop >= len(stops):
        return None
    return stops[stop].get("evaluate", {}).get(expr)


def reason_of(answer):
    """('stale'|'renote'|'M2'|'M4'|'catch-all'|'missing', detail) from a live answer."""
    if answer is None:
        return ("missing", "")
    if answer.get("success"):
        return ("stale", answer.get("result", ""))
    msg = answer.get("message", "") or ""
    m = INDEXER_RE.search(msg)
    if m:
        return ("M4", m.group(1))
    if PROPERTY_MSG in msg:
        return ("M2", "")
    if CATCH_ALL in msg:
        return ("catch-all", "")
    # a refusal the evaluator only reaches by performing the operation -- an
    # out-of-range index, say. The expression is answered; the note is wrong.
    return ("renote", msg[:80])


# ---------------------------------------------------------------------------
# receiver types, read from the same capture
#
# Phase 1 already indexes arrays (including multi-dimensional) and List<T>, so
# an indexed expression the engine refuses on its SHAPE is waiting on the
# parser, not on the indexer -- unless the thing being indexed has a real
# indexer. The capture's own variables carry the declared type, which is the
# only evidence here that does not depend on reading the corpus.

SUPPORTED_INDEX_RE = re.compile(r"(\[\s*,*\s*\]$)|(^System\.Collections\.Generic\.List<)")


def locals_types(captures, scenario, stop, cache):
    key = (scenario, stop)
    if key in cache:
        return cache[key]
    types = {}
    doc = cache.get(("doc", scenario), False)
    if doc is False:
        path = os.path.join(captures, scenario, "hexdbg_net10.0.json")
        doc = None
        if os.path.exists(path):
            with open(path, encoding="utf-8") as fh:
                doc = json.load(fh)
        cache[("doc", scenario)] = doc
    if doc:
        stops = doc.get("stops", [])
        if stop < len(stops):
            for scope in stops[stop].get("scopes", []):
                for var in scope.get("variables", []):
                    if var.get("name") and var.get("type"):
                        types.setdefault(var["name"], var["type"])
    cache[key] = types
    return types


# Receivers that are not locals and so are not in the capture's variables. One
# entry per member, with the corpus line that declares it, because the survey's
# count depends on whether the thing indexed has a real indexer.
KNOWN_MEMBER_TYPES = {
    # corpus/ported/VSCodeTestEvaluate/Program.cs:177 -- public int[] array
    "object_with_array?.array": "int[]",
    "object_with_array_null?.array": "int[]",
}


def index_receiver(expr):
    """The expression text whose value is indexed by the first top-level `[`."""
    depth = 0
    toks = tokenize(expr)
    for i, (kind, text) in enumerate(toks):
        if kind == "punct":
            if text == "(":
                depth += 1
            elif text == ")":
                depth -= 1
            elif text in ("[", "?[") and depth == 0:
                if i == 0:
                    return None
                if toks[i - 1][0] == "ident" and i == 1:
                    return toks[i - 1][1]
                # a member chain: rebuild it from the source text up to the `[`
                cut = expr.index("[" if text == "[" else "?[")
                return expr[:cut].strip()
    return None


def receiver_type(expr, types):
    recv = index_receiver(expr)
    if not recv:
        return None, None
    return recv, types.get(recv) or KNOWN_MEMBER_TYPES.get(recv)



# ---------------------------------------------------------------------------
# The rest of the hexdbg gap backlog.
#
# The note class above is the evaluator's own refusals. Phase 3 also closes gaps
# recorded under other notes -- most of them property reads at *expansion* paths,
# which is why the evaluator class alone under-counts M2. One line per class,
# keyed on a distinctive piece of the note, mapped by hand and meant to be read:
# a class not named here is counted as "not Phase 3's to close" and printed, so a
# new class shows up rather than disappearing.

OTHER_CLASSES = [
    # (milestone, key substring, short label)
    ("M2", "no properties (Message, Source, Data", "object expansion: System.Exception's properties"),
    ("M2", "instance fields only and its evaluator does", "object expansion + evaluator, mixed"),
    ("M2", "prop_i_noset is a get-only property", "set on a get-only property, and its read-back"),
    ("M2", "netcoredbg lists properties next to fields and evaluates each getter",
     "object expansion: List/Dictionary properties"),
    ("M2", "Expanding a delegate", "object expansion: delegate properties"),
    ("M2", "instance fields only: no properties (Count, Capacity, Item", "object expansion: collection properties"),
    ("M2", "Static members node lists static properties", "Static members: the property half"),
    ("M2", "Count is a property, whose getter needs func-eval", "Count through the evaluator"),
    ("M2", "plus a 'Static members' node); netcoredbg also lists properties",
     "object expansion: Link.Name and friends"),
    ("M2", "hexdbg lists an object's instance fields; netcoredbg also lists its properties",
     "object expansion: Captured.Doubled, Lazy<T>"),
    ("M2", "Expanding a System.Threading.Thread local", "object expansion: Thread's properties"),
    ("M3", "TestImplicitCast1 declares user-defined implicit conversion operators",
     "user-defined implicit conversion in a set"),
    ("M3", "TestImplicitCast3 is a struct with a user-defined implicit",
     "user-defined implicit conversion, struct"),
    ("M3", "so from that point the two debuggees hold different values",
     "divergent debuggee state after a refused set"),
    ("M3", "TestTimeOut() never returns", "a call that never returns (the budget question)"),
    ("M3", "For the condition 'method_with_exc()'", "a breakpoint condition that calls"),
    ("M4", "A string-keyed indexer", "dict[\"c\"] through the real comparer"),
    ("M4", "Both arms fail to index a Span<T>", "Span<T> indexing"),
    ("M6", "Assigning a string needs a new string object", "string assignment (NewString)"),
    ("M6", "node- and tree-backed, so hexdbg has no view", "tree-backed views ([DebuggerTypeProxy])"),
    ("Q3", "A static of a type whose initializer has not run",
     "EVALUATOR.md section 8, question 3: an unrun .cctor"),
]


def other_classes():
    """milestone -> [(entries, label)], plus the classes not mapped."""
    files = sorted(
        glob.glob(os.path.join(ROOT, "scenarios", "adjudications", "*.json"))
        + glob.glob(os.path.join(ROOT, "scenarios", "adjudications", "platform", "*.json"))
        + glob.glob(os.path.join(ROOT, "scenarios", "ported", "adjudications", "*.json"))
    )
    per_note = collections.Counter()
    note_scenarios = collections.defaultdict(set)
    for path in files:
        with open(path, encoding="utf-8") as fh:
            doc = json.load(fh)
        scenario = os.path.basename(path)[:-5]
        for entry in doc.get("entries", {}).values():
            if "hexdbg" not in entry.get("pair", "") or entry.get("verdict") != "gap":
                continue
            note = entry.get("note", "")
            if note.startswith(NOTE_PREFIX):
                continue
            per_note[note] += 1
            note_scenarios[note].add(scenario)

    mapped = collections.defaultdict(list)
    claimed = collections.Counter()
    for milestone, key, label in OTHER_CLASSES:
        total, spread = 0, set()
        for note, count in per_note.items():
            if key in note:
                total += count
                spread |= note_scenarios[note]
                claimed[note] += 1
        if total:
            mapped[milestone].append((total, label, len(spread)))
    # a note matching two keys would be counted twice; say so rather than lie
    doubled = [(per_note[n], n) for n, hits in claimed.items() if hits > 1]
    unmapped = [(c, n) for n, c in per_note.items() if n not in claimed]
    return mapped, sorted(unmapped, reverse=True), sorted(doubled, reverse=True)

# ---------------------------------------------------------------------------
# controls. The classifier decides which milestone gets built first, so the
# readings it is easy to get wrong are pinned here: a cast against a
# parenthesised operand, `<` as a comparison against `<` as a generic argument
# list, a call on a literal, an index whose receiver is an array.

SELF_TEST = [
    ("true && false", {"literal", "operator"}, "M1"),
    ("-decimalUnary", {"operator"}, "M1"),
    ("+(-7)", {"literal", "operator", "paren"}, "M1"),
    ("sizeof(int)", {"keyword:sizeof", "paren"}, "M1"),
    ("i1 < i2", {"operator"}, "M1"),
    ("a?.b", {"member", "null-conditional"}, "M1"),
    ("array1[ 1 ]", {"literal", "index"}, "M4"),          # M1 once the receiver is known
    ('"test" + ""', {"literal", "operator"}, "M1"),
    ("test_funct1()", {"call"}, "M3"),
    ('schofmy.retu<string>("abc")', {"call", "member", "literal", "generic-args"}, "M3"),
    ('"string".ToString()', {"call", "member", "literal", "literal-receiver"}, "M3"),
    ("dictis[ i1 + i2]", {"index", "operator"}, "M4"),
    ("listms[3].s", {"index", "member", "literal"}, "M4"),
    ("list.Where(x => x.Id > 5)", {"call", "member", "lambda", "literal", "operator"}, "M5"),
]


def self_test():
    failures = 0
    for expr, want_feats, want_ms in SELF_TEST:
        got = constructs(expr)
        ms = closing_milestone(got)
        if got != want_feats or ms != want_ms:
            failures += 1
            print("FAIL %-32s constructs %s (want %s), %s (want %s)"
                  % (expr, sorted(got), sorted(want_feats), ms, want_ms))
    # the receiver rule, which is what keeps arrays out of M4
    for expr, recv in (("array1[ 1 ]", "array1"), ("slist[str[2]]", "slist"),
                       ("object_with_array?.array[1]", "object_with_array?.array")):
        got, _ = receiver_type(expr, {})
        if got != recv:
            failures += 1
            print("FAIL %-32s receiver %r (want %r)" % (expr, got, recv))
    print("%d controls, %d failed" % (len(SELF_TEST) + 3, failures))
    return 1 if failures else 0


# ---------------------------------------------------------------------------
# --walls: func-eval's second slice (EVALUATOR.md section 8 question 10) counts its
# targets by the wall the engine's live answer names, not by a note: every string in
# every hexdbg arm's capture that is one of the interpreter's call refusals.

WALLS = (
    # step 3 (escalation) first: its sentences quote the wall they grew from
    ("writes to the program (refused by name)", re.compile(r"'([^']+)' writes to the program")),
    ("cross-thread dependency", re.compile(r"(requires all threads to run)")),
    ("no enclosing call can be made", re.compile(r"and '([^']+)', the call it was reached from, cannot be made")),
    ("placeholder", re.compile(r"the IL body of '([^']+)' is a placeholder")),
    ("placeholder (calls itself)", re.compile(r"the IL body of '([^']+)' calls itself")),
    ("no IL body", re.compile(r"'([^']+)' has no IL body to interpret")),
    ("thread id", re.compile(r"(Environment\.CurrentManagedThreadId) is read from the stopped thread's")),
    # walls the leaf cannot be made past, which step 3 escalates from
    ("store into the program", re.compile(r"the interpreter reached (a field store|an element store|a static field store|a store through an unmanaged pointer)")),
    ("unmanaged pointer", re.compile(r"(reading [a-z ]+ through an unmanaged pointer) is not implemented")),
    ("allocation", re.compile(r"(the interpreter does not allocate in the debuggee)")),
    ("catch rule", re.compile(r"the program would have handled this: .* in '([^']+)'")),
    ("built argument", re.compile(r"is (?:an object|a string) this evaluation built.*?'([^']+)'")),
    # the two outright refusals step 3 names (property via binder/chain walk, indexer)
    ("property refused outright", re.compile(r"'([^']+)' is not evaluated: it is a property or method, and those are Phase 3")),
    ("indexer refused outright", re.compile(r"indexing a '([^']+)' goes through its indexer")),
    # what an onRequest offer names (step 3 offers the escalated call)
    ("offered call", re.compile(r"<not evaluated: this needs (?:a call to|calls to) '([^']+)'")),
)


def survey_walls(captures):
    """(arm, kind, method) -> [rows, scenarios], from every hexdbg arm in the archive."""
    out = collections.defaultdict(lambda: [0, set()])

    def walk(node, scenario, arm):
        if isinstance(node, dict):
            for v in node.values():
                walk(v, scenario, arm)
        elif isinstance(node, list):
            for v in node:
                walk(v, scenario, arm)
        elif isinstance(node, str):
            for kind, pattern in WALLS:
                m = pattern.search(node)
                if m:
                    # a refusal the second slice has since worded is still that wall
                    if "it is not run in the program instead" in node:
                        kind += ", not made"
                    entry = out[(arm, kind, m.group(1))]
                    entry[0] += 1
                    entry[1].add(scenario)
                    break

    for path in sorted(glob.glob(os.path.join(captures, "*", "hexdbg*_net*.json"))):
        scenario = os.path.basename(os.path.dirname(path))
        arm = os.path.basename(path)[:-5]
        with open(path, encoding="utf-8") as fh:
            walk(json.load(fh), scenario, arm)
    return out


def print_walls(captures):
    walls = survey_walls(captures)
    print("Func-eval's second slice: the call walls in %s" % os.path.basename(captures))
    print("(rows: every evaluate result and tree value that names the wall)")
    for arm in sorted({k[0] for k in walls}):
        print("\n  %s" % arm)
        rows = sorted(((v[0], k[1], k[2], v[1]) for k, v in walls.items() if k[0] == arm),
                      key=lambda r: (r[1], -r[0]))
        for kind in sorted({r[1] for r in rows}):
            total = sum(r[0] for r in rows if r[1] == kind)
            print("    %-34s %5d" % (kind, total))
            for count, _, method, scenarios in (r for r in rows if r[1] == kind):
                print("      %5d  %-62s %s" % (count, method, ",".join(sorted(scenarios))))
    return 0


# ---------------------------------------------------------------------------
# --rendering: func-eval's second slice, step 4 (EVALUATOR.md section 8 question 10).
# Rendering never refused before step 4 -- a presentation that needed code fell back to
# `{Ns.Type}` (or, for an exception's message, to `_message`) without a word -- so its
# targets are not in any refusal sentence. They are counted by where an oracle that runs
# the code (sharpdbg runs `ToString`, `[DebuggerDisplay]` and proxies; its `exceptionInfo`
# reads `Message`) shows something hexdbg does not; and, on an archive dumped after step 4,
# by what hexdbg itself now says: an offer naming a presentation's call, a `Proxy View` row,
# a writing call refused in a value's place.

DEFAULT_TEXT = re.compile(r"^\{[^{}]*\}$")
RENDER_OFFER = re.compile(r"<not evaluated: this needs (?:a call to|calls to) '([^']+)'")


def _tree_rows(node, prefix, out):
    """Flatten a capture's scopes into {path: (name, value, type)}."""
    if isinstance(node, dict):
        if "name" in node and "value" in node:
            path = prefix + "/" + node["name"]
            out[path] = (node["name"], node.get("value"), node.get("type"))
            for child in node.get("children", []) or []:
                _tree_rows(child, path, out)
            return
        for key, value in node.items():
            _tree_rows(value, prefix + "." + key, out)
    elif isinstance(node, list):
        for i, value in enumerate(node):
            _tree_rows(value, prefix + "[%d]" % i, out)


def _exception_messages(stops):
    """{marker: [message at each level]} for every stop with an `exceptionInfo`."""
    out = {}
    for i, stop in enumerate(stops):
        info = stop.get("exceptionInfo") or {}
        details, chain = info.get("details"), []
        while isinstance(details, dict):
            chain.append(details.get("message"))
            inner = details.get("innerException") or []
            details = inner[0] if inner else None
        if info:
            out["%s#%d" % (stop.get("marker"), i)] = chain
    return out


def survey_rendering(captures):
    """(arm, kind, detail) -> [rows, scenarios]."""
    out = collections.defaultdict(lambda: [0, set()])

    def add(arm, kind, detail, scenario, n=1):
        entry = out[(arm, kind, detail)]
        entry[0] += n
        entry[1].add(scenario)

    for scenario_dir in sorted(glob.glob(os.path.join(captures, "*"))):
        scenario = os.path.basename(scenario_dir)
        sharp_path = os.path.join(scenario_dir, "sharpdbg_net10.0.json")
        sharp = {}
        sharp_messages = {}
        if os.path.exists(sharp_path):
            with open(sharp_path, encoding="utf-8") as fh:
                stops = json.load(fh).get("stops", [])
            for i, stop in enumerate(stops):
                _tree_rows(stop.get("scopes"), "stop%d" % i, sharp)
            sharp_messages = _exception_messages(stops)
        for path in sorted(glob.glob(os.path.join(scenario_dir, "hexdbg*_net*.json"))):
            arm = os.path.basename(path)[:-5]
            with open(path, encoding="utf-8") as fh:
                stops = json.load(fh).get("stops", [])
            rows = {}
            for i, stop in enumerate(stops):
                _tree_rows(stop.get("scopes"), "stop%d" % i, rows)
            for key, (name, value, type_name) in rows.items():
                value, type_name = value or "", type_name or ""
                other = sharp.get(key)
                default_text = value == "{%s}" % type_name
                if default_text and other and other[1] != value and not type_name.endswith("]"):
                    kind = "default text, oracle summarises (exception)" if type_name.endswith("Exception") else "default text, oracle summarises"
                    add(arm, kind, type_name, scenario)
                offer = RENDER_OFFER.search(value)
                # A presentation's offer keeps the value's type (a step 3 offer of a
                # property or an evaluation has none), and a proxy's is its own row.
                if offer and (type_name or name == "Proxy View"):
                    add(arm, "presentation offered", offer.group(1), scenario)
                elif name == "Proxy View" and value.startswith("<unavailable"):
                    add(arm, "proxy not made", value[:60], scenario)
                elif value.startswith("<not evaluated: ") and "writes to the program" in value:
                    add(arm, "presentation refused: writes", value.split("'")[1], scenario)
                elif not default_text and DEFAULT_TEXT.match(value) and type_name and not type_name.endswith("]") and name != "Proxy View":
                    add(arm, "ToString shown", type_name, scenario)
            for key, chain in _exception_messages(stops).items():
                theirs = sharp_messages.get(key)
                if theirs is not None and theirs[:1] != chain[:1]:
                    add(arm, "exception message differs from sharpdbg's", "%r vs %r" % (chain[0] if chain else None, theirs[0] if theirs else None), scenario)
    return out


def print_rendering(captures):
    found = survey_rendering(captures)
    print("Func-eval's second slice, step 4: rendering in %s" % os.path.basename(captures))
    for arm in sorted({k[0] for k in found}):
        print("\n  %s" % arm)
        for kind in sorted({k[1] for k in found if k[0] == arm}):
            rows = sorted(((v[0], k[2], v[1]) for k, v in found.items() if k[0] == arm and k[1] == kind), key=lambda r: -r[0])
            print("    %-46s %5d" % (kind, sum(r[0] for r in rows)))
            for count, detail, scenarios in rows:
                print("      %5d  %-70s %s" % (count, detail[:70], ",".join(sorted(scenarios))))
    return 0


# ---------------------------------------------------------------------------
# --writes: func-eval's second slice, step 5 (EVALUATOR.md section 8 question 10). Its
# targets are (1) the set rows hexdbg refuses because a write needs program code -- a
# property's setter, a new string (NewString) -- read off every `set` step's response; (2) the
# refusals that name an argument no call could be handed because the interpretation built
# it -- a string, a copy of a struct -- or because it is a struct in place, which step 3 had
# no handle for; and (3) the struct presentations step 4 left at `{Ns.Type}` (`--rendering`
# counts those by type).

SET_CLASSES = (
    ("string assignment (NewString)", re.compile(r"assigning a string needs a new string object in the debuggee")),
    ("property setter", re.compile(r"is a property, and assigning to it runs its setter")),
    ("setter refused or threw", re.compile(r"is not set: its setter '([^']+)' threw|is assigned by its setter")),
    ("whole-struct assignment", re.compile(r"is a struct; assign its fields individually")),
    ("conversion needs an evaluator", re.compile(r"needs an expression evaluator")),
    ("not assignable", re.compile(r"is not assignable")),
    ("cannot convert", re.compile(r"^cannot convert")),
    ("out of range", re.compile(r"is outside the range")),
)

ARGUMENT_WALLS = (
    ("string the evaluation built", re.compile(r"(?:its (?:receiver|argument \d+)) is a string this evaluation built")),
    ("struct copy the evaluation holds", re.compile(r"(?:its (?:receiver|argument \d+)) is a copy of a struct the evaluation holds")),
    ("struct held in place", re.compile(r"(?:its (?:receiver|argument \d+)) is a struct the program holds in place")),
)


def survey_writes(captures):
    """(arm, kind, detail) -> [rows, scenarios]."""
    out = collections.defaultdict(lambda: [0, set()])

    def add(arm, kind, detail, scenario):
        entry = out[(arm, kind, detail)]
        entry[0] += 1
        entry[1].add(scenario)

    def strings(node):
        if isinstance(node, dict):
            for v in node.values():
                yield from strings(v)
        elif isinstance(node, list):
            for v in node:
                yield from strings(v)
        elif isinstance(node, str):
            yield node

    for path in sorted(glob.glob(os.path.join(captures, "*", "hexdbg*_net*.json"))):
        scenario = os.path.basename(os.path.dirname(path))
        arm = os.path.basename(path)[:-5]
        with open(path, encoding="utf-8") as fh:
            stops = json.load(fh).get("stops", [])
        for stop in stops:
            for step, answer in (stop.get("set") or {}).items():
                if answer.get("success"):
                    add(arm, "set: succeeded", "", scenario)
                    continue
                message = answer.get("message") or ""
                for kind, pattern in SET_CLASSES:
                    if pattern.search(message):
                        add(arm, "set refused: " + kind, "", scenario)
                        break
                else:
                    add(arm, "set refused: other", message[:70], scenario)
        for text in strings(stops):
            for kind, pattern in ARGUMENT_WALLS:
                if pattern.search(text):
                    add(arm, "argument: " + kind, "", scenario)
                    break
    return out


def print_writes(captures):
    found = survey_writes(captures)
    print("Func-eval's second slice, step 5: writes and built arguments in %s" % os.path.basename(captures))
    print("(set rows: one per set step; arguments: every evaluate result and tree value naming the wall)")
    for arm in sorted({k[0] for k in found}):
        print("\n  %s" % arm)
        for kind in sorted({k[1] for k in found if k[0] == arm}):
            rows = sorted(((v[0], k[2], v[1]) for k, v in found.items() if k[0] == arm and k[1] == kind), key=lambda r: -r[0])
            print("    %-46s %5d   %s" % (kind, sum(r[0] for r in rows), ",".join(sorted(set().union(*(r[2] for r in rows))))))
            for count, detail, scenarios in rows:
                if detail:
                    print("      %5d  %-70s %s" % (count, detail[:70], ",".join(sorted(scenarios))))
    return 0


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--self-test", action="store_true",
                    help="check the classifier against known readings and exit")
    ap.add_argument("--walls", action="store_true",
                    help="count the calls the interpreter could not make (JIT placeholders, "
                         "methods with no IL body), by method, per hexdbg arm, from the "
                         "archive's live answers: func-eval's second slice's targets")
    ap.add_argument("--rendering", action="store_true",
                    help="count where a value's presentation needs program code (a ToString "
                         "override, a DebuggerDisplay member, a DebuggerTypeProxy, an "
                         "exception's Message): rows an oracle summarises and hexdbg shows "
                         "as {Ns.Type}, and step 4's own offers and refusals")
    ap.add_argument("--writes", action="store_true",
                    help="count what step 5 targets: set rows refused because a write needs "
                         "program code (a setter, a new string), and refusals naming an "
                         "argument no call could be handed (a built string, a struct copy, a "
                         "struct in place), per hexdbg arm")
    ap.add_argument("--captures", default="captures-win-x64",
                    help="archive of captures to read hexdbg's live answers from. The "
                         "numbers are only as current as the archive: this survey read "
                         "the 2026-09-10 captures-win on 2026-09-13 and reported M1 at "
                         "1,000 entries that M1b had already closed. The archive's name "
                         "is printed above the table for exactly that reason.")
    ap.add_argument("--samples", action="store_true")
    ap.add_argument("--list", metavar="BUCKET", help="every expression in one bucket (M1..M6, stale)")
    args = ap.parse_args(argv)

    if args.self_test:
        return self_test()

    captures = args.captures
    if not os.path.isabs(captures):
        captures = os.path.join(ROOT, captures)
    if args.walls:
        return print_walls(captures)
    if args.rendering:
        return print_rendering(captures)
    if args.writes:
        return print_writes(captures)

    total, exprs, off_path = collect_entries()

    cache = {}
    type_cache = {}
    unknown_receivers = {}
    by_ms_entries = collections.Counter()
    by_ms_exprs = collections.Counter()
    by_construct_entries = collections.Counter()
    by_construct_exprs = collections.Counter()
    by_indexer_type = collections.Counter()
    members = collections.defaultdict(list)
    unclassified, no_capture = [], []

    for expr, rec in sorted(exprs.items()):
        scenario, stop = sorted(rec["stops"])[0]
        answer = live_answer(captures, scenario, stop, expr, cache)
        kind, detail = reason_of(answer)

        if kind == "missing":
            no_capture.append((expr, scenario, stop))
            bucket = None
        elif kind in ("stale", "renote"):
            bucket = kind
        elif kind in ("M2", "M4"):
            bucket = kind
            if kind == "M4":
                by_indexer_type[detail] += rec["entries"]
        elif kind == "catch-all":
            try:
                feats = constructs(expr)
            except ValueError as exc:
                unclassified.append((expr, str(exc)))
                bucket = None
            else:
                if "index" in feats:
                    types = locals_types(captures, scenario, stop, type_cache)
                    recv, rtype = receiver_type(expr, types)
                    if rtype and SUPPORTED_INDEX_RE.search(rtype):
                        # Phase 1 indexes this already; the shape is what stops it
                        feats.discard("index")
                    elif rtype:
                        by_indexer_type[rtype] += rec["entries"]
                    else:
                        unknown_receivers[expr] = recv
                bucket = closing_milestone(feats)
                if bucket is None:
                    unclassified.append((expr, "unmapped construct in %s" % sorted(feats)))
                for f in feats:
                    by_construct_entries[f] += rec["entries"]
                    by_construct_exprs[f] += 1
        else:
            unclassified.append((expr, "unrecognised refusal: %s" % detail))
            bucket = None

        if bucket:
            by_ms_entries[bucket] += rec["entries"]
            by_ms_exprs[bucket] += 1
            members[bucket].append((rec["entries"], expr, ",".join(sorted(rec["scenarios"]))))

    counted = sum(by_ms_entries.values())
    print("The Phase 1 evaluator's gap class, by expression kind")
    print("=====================================================")
    print("%d entries carry the note; %d distinct expressions; classified from %s"
          % (total, len(exprs), os.path.basename(captures)))
    if off_path:
        print("%d entries are not on an .evaluate path (%s) and are not classified"
              % (sum(off_path.values()), ", ".join("%s: %d" % kv for kv in off_path.items())))
    print()

    print("%-6s %8s %7s   %s" % ("", "entries", "exprs", "what it waits on"))
    for name, what in MILESTONES:
        print("%-6s %8d %7d   %s" % (name, by_ms_entries[name], by_ms_exprs[name], what))
    print("%-6s %8d %7d   %s" % ("stale", by_ms_entries["stale"], by_ms_exprs["stale"],
                                 "the engine answers these now; re-triage, do not count"))
    print("%-6s %8d %7d   %s" % ("renote", by_ms_entries["renote"], by_ms_exprs["renote"],
                                 "answered, still divergent for another reason; re-note"))
    print("%-6s %8d %7d" % ("total", counted, sum(by_ms_exprs.values())))
    print()

    real = counted - by_ms_entries["stale"] - by_ms_entries["renote"]
    print("Entries still refused after each milestone (stale excluded, %d real)" % real)
    print("--------------------------------------------------------------------")
    left = real
    for name, _ in MILESTONES:
        left -= by_ms_entries[name]
        print("  after %-3s %6d left" % (name, left))
    print()

    if by_indexer_type:
        print("M4, by the type being indexed")
        print("-----------------------------")
        for t, c in by_indexer_type.most_common():
            print("  %6d  %s" % (c, t))
        print()

    print("Constructs used by the expressions the engine refuses on their shape")
    print("--------------------------------------------------------------------")
    for feat, c in by_construct_entries.most_common():
        print("  %-18s %6d entries  %5d exprs  -> %s"
              % (feat, c, by_construct_exprs[feat], CONSTRUCT_MILESTONE.get(feat, "?")))
    print()

    if unknown_receivers:
        print("index receiver not resolved for %d expressions (counted as M4):" % len(unknown_receivers))
        for expr, recv in sorted(unknown_receivers.items())[:20]:
            print("   %-45s receiver %r" % (expr, recv))
        print()

    if no_capture:
        print("NO CAPTURE for %d expressions (archive older than the corpus?)" % len(no_capture))
        for expr, scenario, stop in no_capture[:20]:
            print("   %-40s %s stop %d" % (expr, scenario, stop))
        print()

    if unclassified:
        print("UNCLASSIFIED (%d) -- the classifier is behind the engine" % len(unclassified))
        for expr, why in unclassified[:40]:
            print("   %-45s %s" % (expr, why))
        print()

    mapped, unmapped, doubled = other_classes()
    print("The rest of the hexdbg gap backlog, by the milestone that closes it")
    print("------------------------------------------------------------------")
    grand = dict(by_ms_entries)
    for milestone in ("M1", "M2", "M3", "M4", "M5", "M6", "Q3"):
        rows = sorted(mapped.get(milestone, []), reverse=True)
        if not rows:
            continue
        print("  %s" % milestone)
        for count, label, spread in rows:
            print("     %6d  in %2d scenarios  %s" % (count, spread, label))
            grand[milestone] = grand.get(milestone, 0) + count
    print()
    print("Phase 3's whole backlog: the evaluator class plus the above")
    print("-----------------------------------------------------------")
    for name, what in MILESTONES:
        print("  %-3s %6d   %s" % (name, grand.get(name, 0), what))
    print("  %-3s %6d   %s" % ("Q3", grand.get("Q3", 0), "an open question, not a milestone"))
    print()
    print("  NOTE: M1 is overstated and M3 understated by the same ~168 entries (42")
    print("  expressions, all nc-evaluate). A user-defined 'operator +' is a method call,")
    print("  so it is M3's, and this tool classifies on syntax and cannot see that.")
    print("  Measured 2026-09-12; see CONSTRUCT_MILESTONE in this file.")
    print()
    if doubled:
        print("DOUBLE-COUNTED: %d classes match more than one key above; fix OTHER_CLASSES"
              % len(doubled))
        for count, note in doubled:
            print("   %5d  %s" % (count, " ".join(note[:96].split())))
        print()

    if unmapped:
        kept = sum(c for c, _ in unmapped)
        print("Not mapped to a milestone (%d entries in %d classes): most are gaps on the"
              % (kept, len(unmapped)))
        print("oracle, or Phase 2 presentation. Listed so a new class is not swallowed.")
        for count, note in unmapped[:12]:
            print("   %5d  %s" % (count, " ".join(note[:96].split())))
        if len(unmapped) > 12:
            print("   ... %d more classes, %d entries"
                  % (len(unmapped) - 12, sum(c for c, _ in unmapped[12:])))
        print()

    if args.samples:
        for name in [m for m, _ in MILESTONES] + ["stale", "renote"]:
            rows = sorted(members[name], reverse=True)
            if not rows:
                continue
            print("%s (%d expressions)" % (name, len(rows)))
            for count, expr, scen in rows[:14]:
                print("   %3d  %-45s %s" % (count, expr, scen))
            print()

    if args.list:
        for count, expr, scen in sorted(members[args.list], reverse=True):
            print("%3d  %-50s %s" % (count, expr, scen))

    return 1 if (unclassified or no_capture) else 0


if __name__ == "__main__":
    sys.exit(main())
