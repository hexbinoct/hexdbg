# difftest — differential correctness harness

Phase 0 of `../ROADMAP.md` (§6.1). **The load-bearing phase.** The working method for this
project is frontier-model-assisted development at a volume nobody can review line-by-line;
the only thing that makes that safe is an oracle that catches a wrong value automatically.
This is that oracle.

Same program, same breakpoint, same expressions → run under several debuggers → diff the
DAP responses. Per §6.1 a divergence is **a triage item, not automatically a bug**, so the
harness never rules on its own: each divergence is either matched to a recorded human
judgement or reported as untriaged. A run is green when nothing is *untriaged*, not when
nothing differs.

**What a green run does not prove: that an editor can drive hexdbg.** Every arm here is
driven by `dapclient.py`, which sends the requests a scenario names and nothing else. VS Code
sends others, in its own order, with its own arguments, and waits on answers this client
never asks for. `../vscode-smoke/` (2026-09-24) runs the real VS Code client against the
release build; run it too after any change to the DAP surface.

## Run it

```
python -m difftest.run scenarios/*.json                       # the whole suite
python -m difftest.run scenarios/graphs.json --dump ./caps    # full captures as json
python tests/test_diffing.py                                  # negative controls

# triage one class at a time — one cause, one note, one verdict
python -m difftest.run scenarios/basics.json \
    --accept-only "*.evaluate.*" --verdict gap --accept "why these differ"
python -m difftest.run scenarios/*.json \
    --accept-only "*.namedVariables" --as-rule --verdict gap --accept "one cause, many hits"

# a long triage: dump once, then accept class by class without relaunching anything
python -m difftest.run scenarios/ported/nc-evaluate.json --dump ../caps
python -m difftest.run scenarios/ported/nc-evaluate.json --from-dump ../caps \
    --accept-only "*.evaluate.*.message" --accept-left "*0xADDR*" --verdict gap --accept "..."
python -m difftest.run scenarios/ported/nc-evaluate.json      # the live run is the check

# the raw DAP exchange of every arm, one .jsonl per arm, for an upstream report or a race
DIFFTEST_DAP_LOG=../daplog python -m difftest.run scenarios/ported/nc-stepping.json
```

Exit code 0 = no untriaged divergences, 1 = triage needed, 2 = an arm was unavailable.

`--from-dump` re-diffs a run's own normalised output, so an accept records exactly what
that run would have; entries are value-keyed, so one recorded from a dump the engine has
since moved past simply never matches. Fifteen classes for `nc-evaluate` took a minute
this way instead of a quarter of an hour of four-arm launches. `--accept-pair GLOB`
narrows an accept to one arm pairing: the same path and values under two pairings
usually have two causes (a frame count that is a runtime difference on one axis and a
pool-thread frame on another), and a note written for one is wrong on the other.

`tools/get_netcoredbg.py` and `tools/get_sharpdbg.py` (repo root) restore the two oracles
if they are missing.

## The platform axis

Running the suite on two platforms proves each arm behaves the same *there*. It cannot see
one debugger answering differently on macOS than on Linux, because both arms would have
moved together and still agreed with each other. That needs a different comparison: each
arm against **itself**, across platforms.

```
# on each machine
python -m difftest.run scenarios/*.json --dump captures      # one dir per scenario

# offline, once both exist
python -m difftest.crossdiff captures-linux-x64 captures-osx-arm64
```

A dump carries a `_meta.json` naming the platform that produced it, so a comparison can say
where each side came from rather than trusting a directory name. Judgements live in
`scenarios/adjudications/platform/`, separate from the arm-vs-arm files: a platform
difference is a different question, and a note written about two debuggers disagreeing must
not silently cover one debugger disagreeing with itself.

**First run on real archives from two machines, 2026-09-05 (Mac).** `captures-win`
(2026-09-04, four arms) against `captures-osx-arm64` re-dumped the same morning from the
same engine source: 132 pairings, 25 with untriaged platform divergences, report committed
as `crossdiff-win-vs-osx-2026-09-05.txt`. Two lessons before any triage. First, the
archives must be from the same scenario shapes and harness fields, or the report is
archive skew: the first attempt against a three-day-old Mac dump was dominated by
re-ported scenarios and fields that did not exist yet. Second, a fingerprinted arm-vs-arm
entry can be platform-bound without saying so: sharpdbg's one-frame exception
`StackTrace` was judged on Windows with CRLF in the value and did not match the LF value
here, so the Mac got its own twin entry with a `PLATFORM` note (which turned out to be a
normaliser gap, fixed the same day; the twin is now the only entry). **Triaged the same
day on Windows**, class by class, into `scenarios/adjudications/platform/`: the
write-up is "The platform axis, triaged" under Findings, the post-triage report is
`crossdiff-win-vs-osx-2026-09-05-triaged.txt`, and one class of 19 is deliberately still
open, waiting for a second Mac run.

`crossdiff` takes the same `--accept`, `--accept-only`, `--accept-left`, `--accept-right`,
`--accept-pair`, `--verdict` and `--as-rule` flags as `run.py`, and only writes a
judgement file that gained something. An archive's `_meta.json` records the installed
`Microsoft.NETCore.App` versions since 2026-09-05, and the report says when the two
sides differ, or when neither side recorded them: a CoreLib frame at a different line is
the patch axis before it is the platform axis.

**An arm one archive has and the other does not** (`hexdbg-always/net10.0`, until every
machine has re-dumped with it) is never compared and never dropped silently: `crossdiff`
prints `NOTE <scenario>: <arm> is only in <archive>; not compared` per scenario and a
closing line per arm with the count, and the shared arms are compared as usual. It also
notes a hexdbg arm whose `_meta.json` records a func-eval mode on one side only (an archive
dumped before the setting, whose engine had none) or two different modes. `run.py
--from-dump` over such an archive compares the arms it has, names the absent one, and exits
`unavailable` (2), not green; `difftest.stale` judges that pairing's entries only from the
archives that have the arm and lists them as not judged where none does.

`run.py --baseline DIR` does the same comparison but captures fresh first, which is the
developer's version of the question — "does this machine agree with the recorded one?"
`crossdiff` is CI's version, and re-runs nothing.

## Platforms

The suite runs on **win-x64** and **osx-arm64**. netcoredbg publishes a build for every
ROADMAP §0 target platform and `get_netcoredbg.py` picks the one for the host; sharpdbg is
built from source, so it needs a .NET 10 SDK wherever the suite runs.

On macOS, two things are not obvious:

```
export DOTNET_ROOT="$HOME/.dotnet"          # if the SDK is not the system one
python3 tools/get_netcoredbg.py             # strips com.apple.quarantine for you
```

* Running the `net9.0` arm needs the .NET 9 **runtime** as well as the .NET 10 SDK. If it
  is missing that arm reports unavailable rather than failing, so a run can look thinner
  than it is without saying why.
* A netcoredbg downloaded by hand carries `com.apple.quarantine` and Gatekeeper kills it
  with SIGKILL — which surfaces as an adapter that starts and vanishes, not as a
  permission error. The fetcher strips it; `xattr -dr com.apple.quarantine` does it by
  hand.

**A judgement is portable across platforms, and that is a property worth keeping.** The
first macOS run turned up two untriaged divergences that were not about a debugger at all:
an exception's rendered value embeds a stack trace, and the trace carried both an absolute
source path (`F:/…` against `/Users/…`) and the platform's line ending. `normalize.py`
strips a path anywhere inside a string, not only when the string *is* a path, and folds
CRLF to LF — the same class of rule as the path-separator fold that was already there.
Without that, every judgement about an exception value is machine-specific and CI would
re-open them on every runner. The controls in `tests/test_diffing.py` pin both directions:
the same trace normalises alike on the two platforms, and a different file, a different
line, or a different module still diverge.

## Layout

```
difftest/dapclient.py   minimal DAP client: framing, request/response, event waiting
difftest/adapters.py    one class per debugger under test; netcoredbg and sharpdbg
difftest/capture.py     drive one adapter through one scenario, record everything
difftest/normalize.py   strip what two correct debuggers may legitimately disagree about
difftest/diffing.py     structural diff, fingerprints, adjudication store
difftest/run.py         CLI
difftest/crossdiff.py   the platform axis, offline, over two capture archives
difftest/stale.py       adjudications nothing matches any more, over every platform's archive
corpus/                 test programs, one project per shape-family
corpus/ported/          generated from netcoredbg's suite (MIT, Samsung) -- see NOTICE.md
scenarios/              what to run and what to ask
scenarios/adjudications/  recorded judgements: fingerprints and path rules
scenarios/ported/       generated scenarios, with their own adjudications/
tools/port_netcoredbg.py  the generator (ROADMAP 6.3)
tests/                  negative controls for the differ and the capture loop
```

## Corpus

| Program | ROADMAP 6.2 shapes it covers |
|---|---|
| `Basics` | arrays, `List`, `Dictionary`, a small reference chain, primitives, null |
| `Generics` | generics, nested generics, `Box<Pair<string, List<int>>>`, nullable value/reference types, tuples (named and positional), a struct |
| `AsyncIter` | iterator state machine (breakpoint hit 3x), `async`/`await` across `Task.Yield` |
| `Shapes` | `record`, `readonly record struct`, `struct`, `DebuggerDisplay`, `DebuggerTypeProxy`, `DebuggerBrowsable`, boxing |
| `Collections` | BCL collections, 2-D and jagged arrays, empty array, `Span<T>` / `ReadOnlySpan<T>` (ref structs), 1,000- and 300-element collections at paging boundaries |
| `Graphs` | deep chain, self-referencing and mutually cyclic graphs, exception in flight (`$exception` and the caught local) |
| `Stepping` | where a step lands: into a static method, a local function, a lambda, a property getter, an `await`, a `foreach` |
| `Display` | `[DebuggerDisplay]`, one shape per local: `,nq`, escaped braces, an empty string, a fragment naming nothing, a fragment needing a call, inheritance, `Name`/`Type`, a generic, a self-reference, a struct, displayed array and list elements |
| `Goto` | **no scenario** (2026-10-24): set next statement, which neither oracle implements (netcoredbg does not advertise `supportsGotoTargetsRequest`, sharpdbg sets it false), so there is nothing to diff; driven by `hexdbg/crates/engine/tests/goto.rs` and vscode-smoke's session 6 instead. A statement to jump over, one to jump back to, a one-line `for` header, a line a lambda shares, a two-line call, and a `try`/`catch`/`finally` for the runtime's refusals |
| `Memory` | **no scenario** (2026-10-24): `readMemory` / `writeMemory` and `memoryReference`, which neither oracle implements (their `initialize` responses, read live, carry neither capability, and neither sends `memoryReference`), so there is nothing to diff; and the field moves no captured row, since capture keeps named fields only (`collections`, `shapes`, `basics` re-run green, nothing to triage). Driven by `hexdbg/crates/engine/tests/memory.rs` and vscode-smoke's session 8. One local per kind of memory reference: an `int[]`, an empty one, a `string[]`, a struct array, a string, an object, a box, a reference-free struct and one holding a string, an `int`, an enum, a pointer, null, and a `ref` parameter. Built with `AllowUnsafeBlocks` for the pointer |
| `Members` | `[DebuggerBrowsable]` (`Never`, `Collapsed`, `RootHidden`) on fields, statics, base-class fields and properties; the compiler's own `Never` on an auto-property backing field and on a primary constructor's capture; `[DebuggerTypeProxy]` with a property proxy, a field proxy, a throwing proxy, a CoreLib proxy (`Lazy<T>`) and both attributes at once |
| `Embedded` | built as a CI package is: every source embedded in the PDB (`EmbedAllSources`) and the build directory mapped to `/_/Embedded` (`PathMap`), so the text exists only in the PDB. No scenario (below, "Modules, loaded sources and embedded source"); the engine's `modules.rs`, `ppdb`'s corpus test and vscode-smoke use it |
| `SourceLinked` | built as a package whose sources are linked, not embedded: the build directory mapped to `/_/SourceLinked`, the SDK's own SourceLink generation off and `sourcelink.json` given to the compiler instead, sending `/_/SourceLinked/*` to `http://127.0.0.1:28461/hexdbg/SourceLinked/*` -- a server the tests run, so nothing needs the internet. Three documents: one the server has, one it answers with another revision, one it does not have. No scenario (below, "SourceLink"); the engine's `sourcelink.rs` and vscode-smoke's eighth session use it |
| `Enumerators` | added 2026-10-25, scenario 2026-10-26 (`enumerators.json`): enumerators seen through the non-generic `IEnumerator` -- a `List<int>.Enumerator` the program boxed, and a compiler-generated iterator whose `Current` is implemented explicitly -- for member lookup by the static type, boxing casts and a failing cast; the engine's `enumerators.rs` uses it too |
| `Modern` | added 2026-10-25 (below, "Modern C#: a bug hunt"): a multi-line switch expression with a `when` arm, a static and a capturing local function in one statement, an async chain whose continuations run inline inside the completion of the method each awaited (`Task.Delay` underneath, so every await suspends), and an async iterator consumed by `await foreach`; the synchronous shapes run last; with the argument `rethrown` only, an exception that faults a task and is rethrown, unhandled, by `Main`'s await. Scenario `modern.json`; the engine's `modern.rs` and `ppdb`'s corpus test use it too |

Breakpoints are placed by `// BREAK: name` markers in the source and referred to by name
from the scenario. Hardcoded line numbers are a silent-failure mode: edit the program, the
scenario stops somewhere else, and the diff comes back empty and green for the wrong
reason. A scenario may also declare `stops` when a breakpoint is hit more than once, and a
breakpoint may carry a `steps` script -- `["in", "over", "out"]` -- to drive stepping from
it; see Findings > Stepping.

## Ported stepping tests

`port_netcoredbg.py` harvests two different things, because netcoredbg's tests assert two
different kinds of thing. Evaluate tests give up an expression list per breakpoint.
**Stepping tests give up a step script**, and the script is the `Label.Checkpoint` chain:
each block asserts where the last step landed and issues the next one, naming its
successor, so following `from` → `to` *is* the test.

The chain has to be walked, not read in file order — a block sits next to the code it steps
through, not at its position in the sequence — and a walk that stops early would port a
fraction of the test and still look green, so an unreachable block is a hard error.

These tests are driven from the **entry point**, not from a breakpoint: they launch with
`stopAtEntry` and walk from there, which is why a scenario may carry `entry_steps` as well
as per-breakpoint `steps`. Their breakpoints are still declared, because the interaction is
itself under test — netcoredbg's own comment says "check that step-over and breakpoint
inside method will generate breakpoint and reset step" — but they exist to influence
stepping rather than to be stopped at, so the stop budget is the single entry stop.
`justMyCode` and `stopAtEntry` are read from the test's own launch request: these tests come
in JMC and no-JMC pairs, and porting both with the same flags would produce two identical
scenarios.

**The `WasStep` markers are deliberately not carried across**, for the same reason the
expected values are not. A marker in a `WasStep` is netcoredbg's own answer about where its
stepper lands, and this project has already recorded a place where that answer is wrong —
its `stepIn` does not enter a property getter. Baking it in would make the port agree with
the bug. The capture names each landing from the `// BREAK:` marker on the line it reached,
so the assertion content survives without the assertion.

| ported test | steps | markers | justMyCode |
|---|---:|---:|---|
| `VSCodeTestStepping` | 131 | 81 | true |
| `VSCodeTestNoJMCNoFilterStepping` | 152 | 88 | false |
| `VSCodeTestAsyncStepping` | 45 | 35 | true |
| `VSCodeTestNoJMCAsyncStepping` | 14 | 11 | false |

## Ported corpus (ROADMAP §6.3)

`corpus/ported/` and `scenarios/ported/` are **generated** from netcoredbg's own test-suite
by `tools/port_netcoredbg.py`. MIT, Copyright (c) 2017 Samsung Electronics Co., LTD;
attribution is in `corpus/ported/NOTICE.md` and in every generated file's header.

```
git clone --depth 1 https://github.com/Samsung/netcoredbg.git ../refs/netcoredbg
python tools/port_netcoredbg.py --list            # what is portable, and how big
python tools/port_netcoredbg.py --all-eval        # port every test that evaluates
python -m difftest.run scenarios/ported/*.json
```

**§6.3's framing needed correcting.** The roadmap describes a 95-directory, MI-driven
suite to be ported to DAP assertions. It is 86 directories, and it is not all MI: 44 are
`MITest*`, **30 are already `VSCodeTest*` — DAP** — and 2 are CLI. 24 of the MI tests have a
DAP twin, and of the 20 that do not, 11 are Hot Reload and several more (`MITestGDB`,
`MITestHandshake`, `MITestTarget`) test MI protocol mechanics that have no DAP meaning at
all. So the MI→DAP translation the roadmap budgeted for is largely already done upstream,
and the real task was a different and smaller one: turning netcoredbg's *C# test scripts*
into difftest scenarios.

That turned out to be mechanical because the two projects independently arrived at the
same idea. A netcoredbg test is one file holding both the debuggee and the test script:
the program is annotated with `Label.Breakpoint("BREAK1")` — our `// BREAK: name` — and the
assertions live in `Label.Checkpoint(...)` lambdas inlined into the same method. The port
strips the lambdas, rewrites the markers, and harvests the expressions.

| ported scenario | expressions | breakpoints driven |
|---|---:|---:|
| `nc-evaluate` | 466 | 14 |
| `nc-evalarraysindexers` | 249 | 1 |
| `nc-generic` | 143 | 2 |
| `nc-asynclambdaevaluate` | 70 | 6 |
| `nc-sizeof` | 31 | 1 |
| `nc-extensionmethods` | 21 | 1 |

That is roughly 980 expressions against the 66 the hand-written corpus asks — and the
expressions are the interesting part, being someone else's idea of what a debugger should
be asked rather than ours.

**Expected values are deliberately not ported.** netcoredbg's expectations are
netcoredbg's own answers, and adopting them as golden would bake this project's oracle
bugs into its test suite: `{int[5]}` for an array is an expectation in the source suite
and a recorded divergence here. difftest asks whether the arms agree and lets an
adjudication say which is right.

**Per-breakpoint expressions.** A ported test declares many breakpoints and asserts a
different set of expressions at each, against locals in scope only there — so a breakpoint
may carry its own `evaluate` list, asked only where it stops, alongside the scenario-wide
one asked everywhere. Each stop also records the `marker` it landed on, so a stop in the
wrong place is visible in the diff rather than inferred from a line number.

## Arms

An **arm** is an (adapter, target-framework) pair. Every scenario runs three:

| arm | what it contributes |
|---|---|
| `netcoredbg/net10.0` | the base every other arm is diffed against |
| `netcoredbg/net9.0` | runtime-version axis — the same debugger, a different CLR |
| `sharpdbg/net10.0` | a genuinely different implementation (C# on ClrDebug) |

The runtime axis came first, deliberately: it is a real differential axis — runtime version
genuinely changes debugger-visible behaviour — and it let the harness be built and proven
*before* a second debugger existed. But it can only ever catch netcoredbg disagreeing with
itself, so a green suite over it alone said little about netcoredbg being *correct*.

sharpdbg is what makes the harness earn its name. It is the second oracle ROADMAP §6.1
asks for, MIT, and speaks the same DAP dialect (`--interpreter=vscode`), so adding it was a
class in `adapters.py` and nothing else. `tools/get_sharpdbg.py` (repo root) clones and
builds it and pins the commit in `refs/sharpdbg-version.txt`; the adapter's `version()`
reports that, so a judgement is attributable to a build rather than to "sharpdbg". Adding
it took the suite from 0 divergences to 441 — see Findings.

**Our engine landed on 2026-09-01 and is the `hexdbg` adapter** (`hexdbg/`, built with
`cargo build --release`; the adapter finds `hexdbg/target/{release,debug}/hexdbg`).
Nothing else here changed. Add `{"adapter": "hexdbg", "framework": "net10.0"}` to a
scenario's `arms` to score it; the seven hand-written scenarios and `nc-generic`,
`nc-variables`, `nc-evaluate`, `nc-evalarraysindexers`, `nc-asynclambdaevaluate`,
`nc-sizeof` and `nc-extensionmethods` carry it. What the third arm found in its first day is in `NEXT.md`, and
each judgement is in the scenario's adjudications file under the
`netcoredbg/net10.0 vs hexdbg/net10.0` pair. One thing the self-check found *in hexdbg*
is worth recording here because it is the same class as netcoredbg's stale tree: a node
that keeps mscordbi's object snapshot keeps showing a field's old value after a set;
hexdbg now re-fetches every node along its path on each read.

**The hexdbg arm has a func-eval mode; the oracles do not** (2026-10-19). Both oracles run
code in the debuggee whenever a value needs it; hexdbg does as its `funcEval` setting says
(`never` / `onRequest` / `always`, EVALUATOR.md §8 question 3). The adapter always sends the
mode in the launch arguments -- `onRequest`, the engine default, unless the arm entry or the
scenario says `"func_eval": "..."` (and `"func_eval_timeout_ms"`) -- because hexdbg also reads a
per-user settings file, and an archive whose mode came from whatever file the box had would
not say what it measured. `run.py` prints the mode beside the arm and `--dump` records it in
`_meta.json` (`"func_eval": {"hexdbg/net10.0": "onRequest"}`).

**An arm in another mode is another arm** (2026-10-19). `{"adapter": "hexdbg", "framework":
"net10.0", "func_eval": "always"}` is named `hexdbg-always/net10.0` (`adapters.arm_name`: the
resolved mode is in the name whenever it is not the default), so its dump file
(`hexdbg-always_net10.0.json`), its pairing and its adjudications are its own, and a note
written about one mode can never cover the other -- in either direction, and no verdict is
inherited between them. Two arms that would share a name are refused. Eight scenarios carry
it -- six from the first slice, `graphs` and `linq` since the second (the sections below say
which and why); `tools/func_eval_reach.py` re-measures where a mode reaches.

**Legal, carried from ROADMAP §6:** netcoredbg and sharpdbg are MIT, so diffing against
them is fine as long as attribution is preserved. **vsdbg is not** — read its EULA before
wiring it in as an automated oracle, and do not decompile it under any reading.

## Why there are tests for the differ

A harness whose entire job is noticing wrong answers is worthless if it cannot be shown to
fail when it should. "Zero divergences between two identical arms" is not evidence that the
comparison works — it is equally consistent with capturing nothing at all, which is the
exact failure mode that would make every later green run a lie.

`tests/test_diffing.py` is the negative control: it asserts the differ catches a changed
value, a dropped variable, a wrong nested child, a wrong `evaluate` result and a differing
stop count, and that normalisation removes volatile handles *without* erasing a real
difference hiding behind them.

It also covers the capture's stop loop, over a scripted DAP peer: a `stopped` event with no
stack must not be captured as a stop, must not shift the stops after it, and must not be
swallowed silently. That one was written after a stray event from sharpdbg made a whole
scenario's comparison meaningless without changing its divergence count much — see
Findings.

The same discipline is already in this project's history: the S0 spike was unblocked by
running a control experiment rather than reasoning about a fifth hypothesis, and the stray
stop above was diagnosed by re-running the scenario under one arm with the whole DAP
conversation kept, rather than by guessing at the differ.

## Adjudications

Two kinds, because one is not enough:

* **entries** are keyed on a fingerprint of the path *and both values*, so if a value
  changes the old judgement stops applying rather than silently covering a different
  disagreement. This is the default and what `--accept` writes.
* **rules** match the path with a glob and ignore values. Some divergences are inherently
  value-unstable — a native handle inside a `System.Type`, the raw bytes behind an
  `Exception`'s stack trace — so a fingerprint for them would never match twice and could
  never be triaged away. A rule may carry an optional `pair` glob, and usually should:
  "sharpdbg never populates `namedVariables`" is a fact about one implementation, and a
  path-only rule for it would also suppress a genuine `namedVariables` divergence between
  the two netcoredbg arms. Entries were always keyed on the pair; rules being pair-blind
  was an asymmetry a broad rule could hide behind.

**A rule never judges a pointer-sized row whose two sides differ in width** (2026-11-13).
A code address differs in every process, which is why such rows are rules; but an address
that moved is above 2^32 on both sides, and netcoredbg prints `nint`/`nuint` from their low
32 bits, so its `0x5d2d543e` beside another arm's `0x7ffd5d2d543e` was blessed by "a code
address differs between runs" -- 152 rows of the win-x64 archive. So `diff` marks a `value`
or `result` whose node either arm types `IntPtr`/`UIntPtr`/`nint`/`nuint` when the two are
non-zero decimal integers and exactly one fits in 32 bits; `triage` lets no rule match a
marked row, and its fingerprint is taken on the two width classes instead of the digits.
It is therefore recorded as an entry (`--accept-left "<pointer-sized*"` selects the class),
which matches in every later process and goes stale the day the arm prints the whole value,
when the row falls back to the address rule. An entry recorded on the values themselves
is still honoured (a constant the corpus pins: `shapes`' `wideNint`). What magnitude cannot see: two arms that both
truncate (netcoredbg on .NET 10 against .NET 9), and a field one arm reads as 0.

Triage is per-class work — one cause, one note, one verdict — so `--accept` takes
`--accept-only GLOB` to record just the divergences matching a pattern, `--verdict` to say
which verdict, and `--as-rule` to write one rule instead of an entry per divergence.
Accepting a whole run under a single note is how a real divergence gets buried under a
plausible sentence. Two causes can share a path shape and differ only in what an arm
answered — `error: 0xADDR` against no message at all on the same `.message` path — so
`--accept-left GLOB` / `--accept-right GLOB` narrow a class by value; the glob is matched
against the value as the report renders it (a repr: `''` is the empty string, `*0xADDR*`
the bare HRESULT, `<absent>` a missing field), entries only, never rules.

Divergence paths name what differed rather than just where it is:
`.stops[0].scopes[0:Locals].variables[1:person].children[0:EqualityContract].children[13:IsActualInterface].name`.

Lists are compared **positionally** — ordering is part of what a debugger gets right or
wrong, so aligning on name would hide a reordering bug. But under `variables`, `children`
and `scopes` a node's `name` *identifies which member it is*, and there positional descent
is only credible while the two arms are listing the same members. When they are not, the
differ reports the membership difference once (`kind: "members"`, or `"order"` when the
same members appear in a different order) and then descends only into the indices whose
names agree.

That distinction was not free. netcoredbg expands a `List<string>` into `_items`, `_size`,
`_version`; sharpdbg shows a collection view `[0]`, `[1]`, `Raw View`. Descending
positionally through that pairs `_size` with `[1]` and reports `2` vs `"beta"` as a value
disagreement between two nodes with nothing to do with each other — one structural
difference becoming forty bogus ones, each needing to be triaged by hand. Adding a second
implementation is what exposed it; a suite diffing netcoredbg against itself never can.

`stops` are in the set too, keyed on their `marker` rather than on a `name`: which
declared line an arm stopped at is an identity in exactly the same sense. It has to be. A
step script can walk onto a breakpoint the run had not reached yet -- netcoredbg steps
straight past a property getter and lands two statements on -- and that arm then captures
fewer stops; descending positionally through that compares `before_loop` against
`call_local`. Keying it cut the stepping scenario from 136 divergences against sharpdbg to
51, and none of the 85 that went away were about a debugger.

`frames` is deliberately *not* in that set: a frame's `name` is a rendered display string,
not an identity, and two correct debuggers format it differently (`Basics.dll!` prefixes,
full parameter lists). Aligning on it would stop the frame's `line`, `column` and `source`
being compared at all. `tests/test_diffing.py` holds a control for exactly that. The price
is that a stack whose *composition* differs in the middle -- .NET 9 resuming an async
continuation through a frame .NET 10 does not have -- cascades positionally through every
frame below it. That cost is visible in `scenarios/adjudications/stepping.json` and is
judged worth paying.

The glob matcher treats `*` as the only metacharacter. It is deliberately not `fnmatch`:
paths are full of brackets, `fnmatch` reads `[...]` as a character class, and a rule that
matches nothing looks exactly like a rule that is not needed. That trap is covered by a
negative control.

A verdict is free-form, and **`expected` is the only one that blesses a divergence as
correct**. Three are in use:

| verdict | meaning |
|---|---|
| `expected` | judged correct — both arms are defensible, or the difference is runtime internals |
| `flaky` | quarantined as timing noise, explicitly *not* blessed (ROADMAP §6.4: "debugger tests are racy by nature") |
| `gap` | a real difference where one arm is genuinely worse — recorded, attributed, not blessed |

The runner prints a separate `NOTE` line for every verdict that is not `expected`, so a
quarantine or a known gap cannot quietly become the norm — and so a typo'd verdict gets
surfaced rather than silently treated as a blessing.

`gap` is what makes the adjudication files worth reading. A second implementation turns
most of ROADMAP §4B and §4C from assertions into measurements, and each one is a `gap`
entry naming the expression or the type that exposed it. The files are, in effect, a
feature backlog derived from evidence rather than from opinion.

### Stale adjudications

An entry is keyed on both values, which is what makes it safe: fix the gap, and the
entry stops matching instead of blessing whatever replaced it. The cost is that a fixed
gap, a re-ported scenario or an oracle bump leaves its old entries behind, matching
nothing, failing nothing, sitting under a note that no longer describes anything. A
green run cannot show them. Until 2026-09-04 they were found by reading the files (the
four hoisted-locals entries, the 34 "set not implemented" ones, 516 after the sharpdbg
0.1.17 bump), which does not scale past a few thousand entries.

So the store now remembers what it was asked. `run.py --stale` prints, after triage,
every entry and rule in the scenario's file that nothing in *this run* matched, one line
per class the way triage recorded them, and marks the ones whose path no capture in the
run has at all (`(path gone)`: a `.breakpoints[0]` in a scenario whose initial set a
re-port removed). Only pairings the run compared count; an entry under an arm that was
unavailable is unjudged, not stale, and is reported as such. `flaky` entries are listed
apart and never counted, since they are recorded *because* they match only sometimes.

That is one run's view, and one run is not enough to prune from. An entry recorded from
the Linux container (`PLATFORM linux-arm64` in its note) or from the Mac is stale on
Windows and current there; the first report on `captures-win` listed 648, and the notes
of most of them say which platform they belong to. The prune therefore lives in
`python -m difftest.stale DUMP [DUMP...]`, which re-diffs every scenario in every archive
it is given, exactly as `--from-dump` would, and reports what no archive matched; with
`--prune` it removes those entries and rewrites the files. Hand it every platform's
archive before trusting `--prune`; with one it says so. Rules are reported, never pruned:
a rule that matches nothing is either dead or a typo, and only its author knows which.

The first prune, 2026-09-04, from the Windows archive alone and only where the report
said `path gone` or the cause was a scenario's own shape: nine entries in `nc-funcbreak`,
`nc-breakpointwithoutstop` and `nc-attach`, left by the re-ports of the same day (the
initial `setBreakpoints` those scenarios no longer send; a function-breakpoint set that
moved under `while_running`; hexdbg's attach answer). A live run of the three afterwards
was the check. The `*.namedVariables` rule is unmatched in eleven one-stop ported
scenarios, where no variable has children to page; it is left, since a scenario gaining
an expansion would need it, and its presence blinds nothing that could occur there.

The second, 2026-10-31 (linux-x64 archive only, on `c3edb16`): 46 entries, chosen by hand
rather than by `--prune`, and only where the corpus itself rules the value out on every
platform. `linq`: 10 `.breakpoints[0].line` entries for requested/bound lines 127/113,
172/151, 178/155, 205/176 and 221/188 (the marker is at 242, bound 205, after the
2026-10-26 corpus growth), and 34 Locals entries at the indexes `toSort`, `bigs`, `ratios`,
`prices` and `maybes` held before `dates` and `spots` were hoisted ahead of them (42-46, now
44-48; each had a matched twin with the same pairing and values at the new index).
`nodeviews`: 2 `.breakpoints[0].line` entries for 137/130 (now 181/172). The other 4955
entries this archive leaves unmatched are value-keyed and may be live on osx or win; they
wait for those archives.

### Checking a triage class before recording it

`CLAUDE.md` says a glob that matches too much **blinds the harness and comes back green**,
and M2b nearly proved it: an accept glob on `*.namedVariables` would have swept 89 entries
of two unrelated causes into one refusal note. What caught it was verifying that the path
shapes named the *same rows* before accepting rather than after. `tools/triage_coverage.py`
makes that check mechanical instead of a habit.

```
python tools/triage_coverage.py <run-output.txt> <classes.json>
```

It records nothing. Given the runner's own output and a table of classes — the same fields
`--accept-only`, `--accept-right`, `--accept-left` and `--accept-pair` take — it prints per
class which untriaged paths that class would claim and **how many distinct answers they
carry**, because one cause usually gives one or two and a long list is the M2b shape. Then
the two numbers that decide whether triage is ready: how many divergences **no** class
claims, and how many **two** classes both claim. A clean report is every item claimed
exactly once with nothing left over, and the exit status says so.

`tools/triage_classes_m3a.json` is M3a's table kept as the worked example: 22 classes over
247 divergences, every one claimed exactly once. It is a record of that triage rather than
something to re-run.

## Findings

All six scenarios are green across all three arms. Everything below is either baseline
behaviour the arms agree on, or a recorded judgement.

### netcoredbg 3.2.0-1092 vs sharpdbg `c182eb2` (both on .NET 10)

441 divergences, all adjudicated: 197 `gap`, 244 `expected`. Re-run on Windows on
2026-09-01, after the normaliser fix the macOS run made, the six scenarios total **437 —
the Mac's figure exactly**: 197 `gap`, unchanged, and 240 `expected`. The four that went
were blessed instances, not judgements, so nothing was re-triaged. The headlines:

- **The three debugger presentation attributes are honoured by sharpdbg and by neither
  netcoredbg arm.** `[DebuggerDisplay("{Amount} {Currency,nq}")]` renders as `12.5 USD`
  against `{Shapes.Money}`; `[DebuggerTypeProxy]` gives `bag` a `Total` child instead of
  the real `Hidden`/`Count`; `[DebuggerBrowsable(Never)]` hides. ROADMAP §4C calls
  `DebuggerDisplay` the best visible-quality return in the project — it now has a working
  reference implementation to diff against rather than a baseline of nothing.
- **The §4B expression-evaluator gap is far wider than `numbers.Length`.** netcoredbg also
  fails `empty.Length`, `someInt.HasValue`, `noneInt.HasValue`, `named.Name` (a property
  through a generic), `named.Where.Y` (a nested tuple field) and `span[3]` (which it fails
  with a bare `error: 0xADDR`). It *does* resolve `names.Count` and `chain.Next.Name`, so
  it is not "member access is broken" flat — the boundary is the finding.
- **sharpdbg is not uniformly ahead.** `grid[1,2]` on a 2-D array returns `9` under
  netcoredbg and fails under sharpdbg with *"CIL execution failed at IL_0004 (call):
  TypeLoadException"* — its IL interpreter cannot resolve the multi-dim `Get()` call.
- **sharpdbg reports a failed `evaluate` as `success: true`**, with the error text in
  `result` rather than `success: false` + `message`. A client cannot tell a lookup failure
  from a value whose contents happen to be that string. This is exactly the failure
  ROADMAP §5 is about — put an agent on the other end and the lie propagates into code
  edits — and our engine must answer `success: false`.
- **netcoredbg reports already-unwound frames as live.** Stopped inside a `catch` at
  `Graphs/Program.cs:43`, it returns three frames — `Main:43`, `Boom:55`, `Main:38` —
  where sharpdbg returns one. `Boom:55` is the throw site and `Main:38` the `Boom(...)`
  call inside the `try`; both unwound before the catch ran. Both arms agree on the top
  frame, so this is the frame *list*, not the stop location.
- **Collection views.** netcoredbg expands `List<T>` into 13 children (`_items`, `_size`,
  `_version`, `Capacity`, `Item`, every explicit interface member) and `Dictionary<K,V>`
  into 28. sharpdbg shows elements plus one `Raw View`, and pages at size — a 1000-element
  list becomes `[0..99]`, `[100..199]`, … where netcoredbg emits 1000 and our 50-child cap
  truncates.
- **sharpdbg lists explicit interface implementations as locals.** Inside an iterator's
  `MoveNext`, netcoredbg reports 4 locals and sharpdbg 6, adding the two `.Current`
  properties of the compiler-generated state machine. netcoredbg's set looks right here.
- **sharpdbg never populates `namedVariables`/`indexedVariables`.** One cause, ~64
  instances, recorded as a pair-scoped rule. It is a paging hint a client acts on, not a
  rendering preference.
- Judged `expected`: frame-name rendering (`Basics.dll!Ns.Type.Method(args)` vs
  `Ns.Type.Method()`), `IntPtr`/`UIntPtr` vs `nint`/`nuint`, and the wording of the
  pending-breakpoint message.

### The ported corpus, triaged

All six ported scenarios are green: every divergence is matched to a recorded judgement and
none is untriaged. **1,502 divergences, all adjudicated — 1,353 `gap` and 149 `expected`**,
recorded as 1,082 fingerprinted entries and 20 rules, class by class, one cause and one
note each. (Figures as first triaged; the table below is current as of 2026-09-01, when
`nc-variables` arrived with the set surface, `nc-generic` gained a third stop and its 32
sets, and `nc-evaluate`'s port was corrected. Every one of those rows is green.)

| scenario | vs netcoredbg/net9 | vs sharpdbg | verdicts (sharpdbg pair) |
|---|---:|---:|---|
| `nc-evaluate` | 10 | 923 | 849 gap, 74 expected |
| `nc-generic` | 0 | 202 | 196 gap, 6 expected |
| `nc-variables` | 0 | 461 | 456 gap, 5 expected |
| the fourteen `--all` ports | 0 | 3–87 each | see "The rest of the DAP suite" |
| `nc-evalarraysindexers` | 0 | 171 | 169 gap, 2 expected |
| `nc-asynclambdaevaluate` | 8 | 136 | 90 gap, 46 expected |
| `nc-sizeof` | 0 | 46 | 44 gap, 2 expected |
| `nc-extensionmethods` | 0 | 27 | 25 gap, 2 expected |

Almost every judgement is `gap` — a real difference where one arm is genuinely worse,
recorded and *not* blessed. That is not a failure of triage; it is what a second
implementation is for. The `expected` ones are three causes only: frame-name and
pending-breakpoint wording, `IntPtr`/`nint` spelling, and the thread-pool frames .NET 9 has
that .NET 10 does not.

#### One stray event was corrupting nc-evaluate's comparison

nc-evaluate was reported here as 1,064 divergences against sharpdbg. It is 926, and the
difference was not a judgement call.

sharpdbg intermittently announces a stop with reason `breakpoint` and **an empty stack**,
between BREAK2 and BREAK3, in roughly one run in eight. Counted as a stop it shifted every
later stop by one position: BREAK4's locals were diffed against BREAK3's, and BREAK14 was
never reached at all. The count barely moved, which is the trap — the divergences were
about the misalignment rather than about the debuggers, and a bulk `--accept` over them
would have blessed hundreds of comparisons between unrelated stops. This is the same
cascade the differ had to be taught to avoid one level down, arriving one level up.

`capture.py` now treats a `stopped` whose `stackTrace` comes back empty as what it is: not
a stop, because there is no frame, no scope, no variable and no expression to record at it.
It is skipped, and *counted*, in `stops_without_stack`. The count is part of the capture, so
an arm that emits one still diverges from an arm that does not — exactly once, where it can
be judged. It is judged: a `flaky` rule in `scenarios/ported/adjudications/nc-evaluate.json`,
quarantined and explicitly not blessed, because our engine must not emit such an event and a
client that trusted one would report a stop it cannot show a stack for. `tests/test_diffing.py`
holds the negative controls — the stray is not captured, the stops after it are not shifted,
and it is not swallowed.

The opposite failure is a stop that never comes. Every wait for a `stopped` also listens
for `terminated` and `exited`, because once either has arrived no stop can follow it — the
same reasoning as the `walked_onto` budget. A program that ends while the capture is still
owed a stop is recorded as `exited_before_stop: true` and the arm moves on; a step that
runs the program out lands on `<exited>`, distinct from `<no stop>`, which is now reserved
for an adapter that says nothing at all. Both are one divergence each, where they can be
judged. Before this, sharpdbg's arm of `nc-nojmcnofilterstepping` — no breakpoints, and
`stopAtEntry` ignored — sat through a 60s timeout on every run for a finding already
recorded three other ways; the scenario now takes under 10s across all three arms. Seven
controls: the early exit is recorded and is not an error, the stops it did make are kept,
a clean run does not carry the field, silence is still an error, and a step off the end
is told apart from a step nobody answered.

#### A claim in this file was wrong

An earlier revision said netcoredbg "cannot index a `Dictionary`, `List` or user-defined
indexer with anything but a plain int literal — `dictis["four"]`, `dictsi[4]`,
`lists[str[4]]` … all fail where sharpdbg answers", and read that as widening the §4B
evaluator gap to indexers. **sharpdbg does not answer them either.** Every one of those
expressions is a deliberate negative test in netcoredbg's suite — the wrong key type for
the collection — and both arms fail. What differs is *what they say*: sharpdbg says
"Argument 1: cannot convert from 'string' to 'int'"; netcoredbg says `error: 0xADDR`. It is
a diagnostic-quality finding, not an evaluator-gap one — and it is the largest single class
in the ported corpus.

#### What the triage found, against netcoredbg

- **`error: 0xADDR` is netcoredbg's most common failure message.** 207 divergent paths where
  both arms fail and netcoredbg's entire explanation is a bare HRESULT, while sharpdbg names
  the cause. Under ROADMAP §5 this is worse than a wrong answer: an agent given
  `error: 0xADDR` cannot tell a syntax error from a type error from an unsupported feature,
  and has nothing to act on.
- **A `?.` that short-circuits is not checked any further.**
  `methodCallTest2Null?.member.Calc2()` returns `null`, typed `MethodCallTest2` — and
  `MethodCallTest2` has no member called `member` at all. sharpdbg correctly answers that it
  does not exist. An agent that has misremembered a field name is told the answer is null
  rather than that it asked the wrong question, and null is a plausible-looking answer it
  will act on.
- **An expression that throws is reported as a successful evaluation.** `simpleInt[11]`
  answers `success: true` with result `{System.IndexOutOfRangeException}`. 52 paths, covering
  `IndexOutOfRange`, `KeyNotFound`, `ArgumentOutOfRange` and `NullReference` through array,
  `List`, `Dictionary` and `SortedList` indexers. sharpdbg reports an error, over its own
  wrong transport. Neither contract is usable: our engine must answer `success: false`,
  naming the exception type and its message.
- **Three type errors on expressions whose values are right.** `sizeof(T)` is typed `uint`
  where C# says `int`, on all 24 primitives the ported test asks about; `1u + 1` is typed
  `long` where the int constant converts to `uint`; and a null-conditional expression is not
  lifted to `Nullable<T>` — `child?.i_child` is typed `int`, and `sinull?[0]` is typed as the
  *receiver's* type. Both arms agree on every value. Diffing `type` and not just `result` is
  what caught all of it.
- Generic method invocation: `ttt.test3<char>('a',"string",'a')` and the static form fail
  with `error: 0xADDR` where sharpdbg answers `97 'a'`.

#### What the triage found, against sharpdbg

- **A failed `evaluate` is still reported as `success: true`** with the error text in
  `result`: 189 divergent paths, against 36 instances in the hand-written suite. It is the
  default path, not an edge case.
- **Multi-dimensional array indexing does not work at all**, constant and computed index
  alike, failing with `TypeLoadException` out of its IL interpreter. The hand-written suite
  found this once, in `grid[1,2]`; the ported corpus shows it is the whole feature.
- **Type parameters are not substituted when resolving a generic call.** `test1(5)` on a
  `TestGeneric<int,string>` fails with "Argument 1: cannot convert from 'int' to 'T'" — it is
  matching the argument against the open type parameter. The mirror of netcoredbg's generic
  gap, at a different boundary.
- **A method call on a string literal fails**: `"string".ToString()` gives "Value 'String' is
  not a primitive CIL value".
- **Captured locals are shown as the closure, not as the user's variables.** Inside a lambda,
  netcoredbg lists `mainVar` and `localVar`; sharpdbg lists `CS$<>8__locals0`, the
  compiler-generated display class. In the other direction sharpdbg lists `scope_i`, an
  enclosing-scope variable that is in scope at the stop and that netcoredbg omits — so neither
  locals set is the right one.
- **The top frame of an async method is named after the user's method**
  (`Program.FuncAsync(int arg_i)`) rather than the state machine
  (`Program.<FuncAsync>d__6.MoveNext()`), which is right — and it is recorded as an *entry*
  precisely so the broad `*.frames[*].name` rule cannot bless a substantive difference as a
  naming convention. Entries win over rules in `triage()`; that is what makes it possible.

### The ported stepping tests

Four tests, 342 steps, driven from the entry point. Two results and one class that is
neither.

**netcoredbg is self-consistent across .NET 9 and .NET 10 over long step chains.**
`nc-stepping` (131 steps) and `nc-nojmcnofilterstepping` (152 steps) produce **zero**
divergences on the runtime axis. For a surface this timing-sensitive that is worth stating
plainly: where a step lands does not move between runtime versions.

**sharpdbg does not honour `stopAtEntry`, so it never runs a ported step script at all.**
It runs on to the first breakpoint; where a test declares none, it runs to program exit
without ever stopping, and the capture records `exited_before_stop` (it used to wait out a
60s timeout for a stop that could not come). Confirmed in source rather
than inferred: `src/SharpDbg.Application/DebugAdapter.cs:359` parses it out of the launch
arguments into `LaunchInfo.StopAtEntry`, and nothing in the repository reads that property
back — the value is accepted and dropped. Reported upstream on 2026-09-01 as
[MattParkerDev/sharpdbg#47](https://github.com/MattParkerDev/sharpdbg/issues/47); the local copy is deliberately not patched, so the
pin at `refs/sharpdbg-version.txt` is what moves when it is fixed. Recorded as `gap`, and as value-keyed entries so
that implementing it would re-open the judgement rather than leave it hidden. **For our
engine `stopAtEntry` is not optional**: a client that asks to stop at entry and is carried
into the program cannot set anything up before `main` runs, which is the §5 shape again.

**The async continuation stack differs systematically between the two runtimes** —
`Task.RunContinuations` / `AwaitTaskContinuation.RunOrScheduleAction` on .NET 10 against
`PortableThreadPool.WorkerThread.WorkerThreadStart` / `TimerQueueTimer.Fire` on .NET 9. 472
divergences in `nc-asyncstepping` and 146 in `nc-nojmcasyncstepping`, and three runs
produced *exactly* 472 every time — on the Mac. Windows gave 466 on 2026-09-01, every one
judged and none untriaged, so the count is stable per machine rather than across machines:
the six that did not fire are value-keyed entries in the same continuation region, which
is the platform axis showing through a runtime-axis number. That stability is the whole judgement: it is a real
runtime difference, not the load-sensitive race quarantined as `flaky` in the hand-written
`stepping` scenario. Same region of the stack, different character — so the stable one is
adjudicated as entries, which re-open if the composition changes, and the racy one as a
rule, which cannot be.

### Stepping

The first surface the harness captures that is not a value. A scenario's breakpoint may
carry a **step script** — `"steps": ["in", "over", "out"]` — and the capture records where
each step landed: the stop reason, the frames, and the *marker*, the `// BREAK: name` on
the line the debugger chose. Naming the landing is what makes it durable; `landed on
inside_property` survives an edit to the program and `landed on line 74` does not, so every
line a step can plausibly land on is marked, not just the ones a breakpoint is set on.

A landing records position and not the variables tree. That is what netcoredbg's own suite
asserts about a step and nothing more — the reason is `step` and the line is the labelled
one — and the depth of the frame list is what separates a step-in from a step-over.

**Expressions at a landing: `landing_evaluate` (2026-10-19).** Some values exist only after a
step — `$returnValue` after a step out — and cannot be asked at the breakpoint the script
started from. A breakpoint may carry `"landing_evaluate": [...]`, asked in the top frame of
*every* landing of its own step script; a scenario-wide `landing_evaluate` is asked at the
landings of every script, `entry_steps` included (the shape mirrors `evaluate`). The landing
then carries `evaluate` in exactly the shape a breakpoint stop records it —
`{expression: {success, result, type, message}}` — so its path reads
`.stops[0].steps[2].evaluate.$returnValue.result`. It is a separate key on purpose, not the
breakpoint's `evaluate` reused: that list is written against the stop's scope, a step-in
lands in another method where its locals do not exist, and asking it at every landing would
be the wall of agreeing "does not exist in the current context" that per-breakpoint lists
were introduced to avoid. And it is opt-in so that **a scenario that does not ask sends the
same requests and records a byte-identical landing** (a landing keeps no frame id, so an
opted-in landing asks for its top frame once more; nothing else is sent). A landing with no
frame records no `evaluate`; an adapter that dies under one is recorded on the expression
and the landing, and the script stops there. Controls in `tests/test_diffing.py`.

Two things the first run of it taught, both now in the harness:

* **A step script can walk onto a breakpoint the run has not reached yet.** netcoredbg
  steps straight past a property getter and lands two statements further on, on a line the
  run was still expecting to *reach*; execution is then already stopped there, so
  continuing never fires that breakpoint. Unaccounted, the run waits out its timeout for a
  stop that cannot come. The stop budget now counts it, and the landing records where the
  arm actually went.
* **`stops` are keyed on their `marker`**, the way `variables` and `children` are keyed on
  their name. When the arms did not stop in the same places, descending positionally
  compares `before_loop` against `call_local` — one real behavioural difference reported as
  a wall of divergences about nothing. Keying it cut this scenario from 136 divergences
  against sharpdbg to 51, and none of the 85 that went away were about a debugger.

#### What it found immediately

- **netcoredbg's `stepIn` does not enter a property getter, and it is not a just-my-code
  policy.** Stopped on `total += box.Value;`, a stepIn lands on the *next statement*,
  having executed `public int Value => seed + 1;` without ever showing it. sharpdbg steps
  into the getter and back out to the same line. The obvious explanation was accessor
  filtering — Visual Studio has a "step into properties" setting and defaults it off — so
  the run was repeated with `justMyCode: false` in the launch arguments. **netcoredbg
  behaves identically.** It is unconditional, and a DAP client has no way to ask for the
  other behaviour, which makes it a gap rather than a preference: an agent that asks to
  step into an accessor is carried past it and told nothing, which is the ROADMAP §5
  failure shape again. (The knob is now a scenario field, `just_my_code`, because
  netcoredbg's own suite tests both settings and the ported stepping tests will need it.)
  **This claim was wrong, corrected 2026-09-02**: the control experiment toggled the
  wrong knob. It *is* a policy, `enableStepFiltering` in the launch arguments (vsdbg's
  name, on by default there and in netcoredbg: Visual Studio's "step over properties and
  operators"), and netcoredbg's own stepping tests set it explicitly. With it off
  netcoredbg enters the getter like the other two arms; this scenario now says
  `enable_step_filtering: false` and all three arms capture six stops. See "The ported
  stepping tests, with hexdbg" below.
- **The consequence is a different stop set**: netcoredbg reaches 4 of the 6 breakpoints
  where sharpdbg reaches all 6, because the steps around the getter walk onto two of them.
  One membership divergence, not a cascade.
- **sharpdbg lists `n`, a `foreach` iteration variable, as a local of `Main` at stops
  outside the loop.** C# scopes it to the loop body; the IL hoists it to the method frame.
  Both are describing something real, but a client shown `n` before the loop is being told
  about a variable that is not in scope, holding whatever the slot happens to contain.
- **Both arms agree on everything else**, which is worth saying: a stepIn on a `foreach`
  header stays on the header on both — neither enters the iterator's `MoveNext` — and a
  stepIn into a static method, a local function and a lambda lands in the same place on
  all three arms.
- On the runtime axis the arms land identically at every step; the only divergences are
  the composition of the async continuation stack, where .NET 9 goes through
  `AsyncTaskMethodBuilder<int>.SetResult()` and .NET 10 does not. Judged `expected` — the
  same netcoredbg build produces both.

### Setting a value

The second surface that is not a read. A breakpoint may carry a **set script**:

```json
"set": [
  {"name": "total", "value": "42"},
  {"in": "Locals/chain", "name": "Name", "value": "\"renamed\""},
  {"in": "Locals/ttt/Static members", "name": "static_i1", "value": "7777"},
  {"expression": "chain.Next.Name", "value": "\"deep\""}
]
```

The first three are `setVariable`; `in` names the container by where it sits in the tree
the debugger showed, walked down from the scope, because a `variablesReference` is one
adapter's number for one run. The last is `setExpression`. Steps run **in order, after**
the variables tree and the expressions are captured, so the tree is the state before any
assignment; each step records the response (`success`, `value`, `type`, `message`) **and
a read-back** of the target afterwards, because the two can disagree, and they do. The
record is keyed on the assignment, the way `evaluate` is keyed on the expression, so a
divergence names it: `.stops[0].set.Locals/this:p_s1 = "changed_string222".value`.

`port_netcoredbg.py` harvests a set script from a checkpoint by following each
`GetVariablesReference` / `GetChildVariablesReference` assignment back to the path it
names. That made `VSCodeTestVariables` portable (437 sets, 62 expressions, none of which
the porter could see before, see below) and put 32 sets back into `nc-generic` that its
first port had dropped. `basics` carries a hand-written script of ten.

#### What it found

**sharpdbg exits on the first `setVariable` or `setExpression` it receives.** stderr says
`SharpDbg DAP protocol dispatcher error: System.NotImplementedException: No handler
implemented for request type 'SetVariableRequest'!`, exit code 1, no response, no
`terminated`. Its `initialize` response already says `SupportsSetVariable = false`, so not
implementing the request is legitimate; taking the process down on it is not, and it costs
that arm every stop after the one it died in. The capture names the step that did it
(`adapter_exited`) and stops asking; everything after it is absent on that arm; one error.
Recorded as `gap`, 480 value-keyed entries across the three scenarios under one note, so
that an adapter which answers the request instead of dying re-opens all of them. Reported
upstream on 2026-09-01 as [MattParkerDev/sharpdbg#48](https://github.com/MattParkerDev/sharpdbg/issues/48).

**The runtime axis is silent.** netcoredbg on .NET 10 and .NET 9 produced **zero**
divergences on 479 set steps. Everything below was therefore invisible to the differ and
was read off a single arm's capture, which is the argument for recording both halves of a
set.

**netcoredbg's response to a property set reports the value from *before* the
assignment.** Every property in `nc-generic`, 8 of 8, both runtimes: `p_s1 =
"changed_string222"` answers `value: "changed2"`, the previous assignment, while the
read-back shows `"changed_string222"`. Fields answer correctly. A `Nullable<double>` local
does the same through `setExpression`: `= 3001` answers `null`, then `= null` answers
`3001`. netcoredbg's own suite never sees this because its `SetVariable` helper checks the
read-back, not the response. Under §5 this is the worst shape available: a client that
believes the response concludes the set did not take, and one that then sets it again is
now reading a stale answer that happens to look right.

**280 of netcoredbg's 286 refusals carry an empty message.** `varChar = testSByte`,
`litByte = -103`, `total = "not an int"`: `success: false, message: ""`. Only the five
`setExpression` refusals for a non-assignable target say why (`'1+1' cannot be assigned
to`), and one says `error: 0xADDR`. Same finding as `evaluate`'s `error: 0xADDR`, on the
write side: an agent cannot tell a type mismatch from an unsupported target.

**After a `setVariable` on a struct's field, the variables tree under the same reference
still shows the old value** (`setVarStruct.field_i = 4001`, read back as `2001`), while
`evaluate` shows the new one. Upstream's own test knows: it passes `ignoreCheck: true` for
exactly these four sets and reads the value through `evaluate` instead. So the tree under
an existing reference is stale after a set, which is the kind of thing a client that
refreshes only the row it edited would carry forward as a wrong value.

**Float rendering, on the read side, found by the new corpus:** netcoredbg shows `9.9f` as
`9.8999996` and `209.9f` as `209.89999`; sharpdbg shows `9.9` and `209.9`, which is
`float.ToString()`'s shortest round-trip since Core 3.0 and what the source literal says.
Recorded as `gap` on the netcoredbg side. A `double` does not show it.

**So one check in the harness is now not differential.** `diffing.self_check` compares
a set's response `value` against its read-back `value` where both succeeded, per arm,
and the findings go through the same store under a pair named `netcoredbg/net10.0
(self)`, reported as `response` against `read-back`. It is deliberately that narrow: two
answers from the same adapter to the same question, a moment apart, that ought to be the
same string. It found the property-set lag on both runtimes (8 entries each in
`nc-generic`, the nullable pair in `nc-variables`) and the stale struct-field tree, all
recorded as `gap` against the arm's own word; `basics` has nothing to say. Six controls.

**Two porter corrections, found because the new test disagreed with the table.**
`VSCodeTestVariables` declares `GetAndCheckValue(trace, frameId, Expression,
ExpectedResult)` where every other test puts the expression last, so the porter harvested
0 of its expressions; and `VSCodeTestEvaluate` overloads it with two expected results, so
the fixed position picked up an expected *type* as an expression. The porter now reads the
argument position from the test's own `Context` class. `nc-evaluate` lost the bogus
`"string"` and gained six `.ToString()` expressions it had missed, and stayed green.
Separately, a checkpoint chain made only of `continue`s is not a step script; treating it
as one had turned `nc-generic` into an entry-driven chain with no expressions at all.

### The rest of the DAP suite (`--all`)

Fourteen more tests, ported on 2026-09-01 because they have a breakpoint marker and nothing
else the porter can harvest: `nc-attach`, `nc-break`, `nc-breakpoint`,
`nc-breakpointwithoutstop`, `nc-disconnect`, `nc-enum`, `nc-env`, `nc-evalnotenglish`,
`nc-exceptionbreakpoint`, `nc-funcbreak`, `nc-nojmcbreakpoint`,
`nc-nojmcexceptionbreakpoint`, `nc-threads`, `nc-unhandledexception`. Each drives its
first marker and captures the variables tree there; `nc-break` came out as a step script
(continues and step-overs across `Debugger.Break()` calls from the entry point). What
these tests are *about* upstream — exception filters, function breakpoints, attach,
disconnect, threads, environment — is mostly not a captured surface yet, so each is one
stop's worth of coverage over a program the corpus did not have. `VSCodeTestSrcBreakpointResolve`
was refused then: it keeps a second source file under `folder/`, and the porter carried only
`Program.cs`. It is ported since 2026-09-05 ("Source path resolution" under Findings).
`--all` skips a test already ported rather than stopping at it.

All fourteen are green; the runtime axis produced **zero** divergences on every one, and
the sharpdbg pairing 3 to 11 each except `nc-enum` (87, all `namedVariables` and the
`Static members` paging hint on enum-typed locals). Three things it found:

- **sharpdbg returns no scopes for a frame that has no locals**; netcoredbg returns a
  `Locals` scope with zero variables. Six of the fourteen stop in such a frame. A client
  cannot tell "no locals here" from "this adapter does not do scopes", and a Variables
  pane that renders scopes as headings shows nothing at all. `gap`.
- **A breakpoint-driven port has to carry `justMyCode`.** `VSCodeTestNoJMCBreakpoint`
  puts its breakpoint in a method marked not-user-code; under the default netcoredbg ran
  to exit (the new `exited_before_stop` said so, in seconds) while sharpdbg, which does
  not implement just-my-code, stopped. The porter now writes `just_my_code: false` when
  the test sets it, and only then, so earlier ports are byte-identical.
- **Both arms report `Debugger.Break()` as `reason: "pause"`.** The one thing `nc-break`'s
  two arms agree on; the rest of that stop is the `stopAtEntry` gap again (sharpdbg#47).
  At the unhandled-exception stop sharpdbg lists two more bottom frames,
  `Thread.StartCallback()` and `[Native to Managed Transition]`; `expected`, keyed on the
  count. Async `Main` is named by its state machine on netcoredbg and by the user's method
  on sharpdbg, pinned as an entry so the frame-name rule cannot bless it silently.

### hexdbg as an arm: `nc-evaluate`

Added 2026-09-02, the first ported evaluation test with the engine as the fourth arm: 471
expressions at 14 stops. First run, 1,471 untriaged. Five were ours and were fixed the
same day, in the engine, before any triage: a namespace-qualified or nested type name
(`VSCodeTestEvaluate.test_static_class1_t.static_field_i1`,
`test_nested.test_nested_1.test_nested_2.nested_static_i`) did not resolve, and neither did
a type by simple name from a frame in a *nested* class, because the frame's namespace was
taken from the wrong end of `Outer.Inner`; a base class's static named through the
derived type (`test_static_child.static_i_f_parent`) was "not a definition"; a lambda's
captured variable showed as the compiler's `CS$<>8__locals0` local with `mainVar` inside
it, and inside the lambda as `this` of a `<>c__DisplayClass` (the environment's fields are
now lifted under their own names, the way both oracles do it); a memberless object carried
`namedVariables: 0`; and a static property named through its type was "does not exist"
where it should say "property, Phase 3". Then 1,399, in fifteen classes, every one
adjudicated. Findings:

- **Reading a static forces the type initializer on both oracles, and that is a
  func-eval with side effects.** Every static type in this corpus is `beforefieldinit`
  and the program never touches the statics, so when a debugger asks, the `.cctor` has
  not run: the storage holds zeroes, and hexdbg, which reads memory, answers `0` where
  the source says `5`, `253`, `301` (22 expressions). netcoredbg and sharpdbg both answer
  what the source says, and both get there the same way (`evalhelpers.cpp`,
  `ManagedDebugger_StaticFields.cs`): allocate an instance of the type without running a
  constructor (`ICorDebugEval2::NewParameterizedObjectNoConstructor`, which makes the
  runtime run the initializer), then func-eval `GC.SuppressFinalize` on it so the
  finalizer never runs. The corpus plants a finalizer that throws *because* its authors
  know that. Recorded as `gap` on hexdbg: a reader expects `5`. But the choice is a Phase 3
  design decision, not a bug to copy: running an initializer on inspection executes user
  code the user did not ask to run, and nothing in ICorDebug says whether a zero is a
  value or an uninitialized slot. **Since item 11 (2026-09-18) the engine says that out
  loud rather than leaving it implied**: a refusal on a null that came from such a static
  names the static and its declaring type and gives both readings of the default, and
  `Variable::may_be_uninitialised` carries the same fact beside a value that reads. A type the runtime has not loaded at all
  (`test_nested_3`) fails `GetStaticFieldValue` with `CORDBG_E_CLASS_NOT_LOADED`; hexdbg
  now says so in words, and every `ComError` names its HRESULT when it can, so the
  engine cannot produce its own `error: 0xADDR`.
- **The debuggee's state changes by being looked at.** Expanding a delegate, netcoredbg
  lists four func-evaluated properties next to `System.Delegate`'s six fields (`Method`,
  `Target`, `HasSingleTarget`, and `HasSingleTarget` again as `(System.Delegate)`). In its
  tree `_methodBase` then holds a `RuntimeMethodInfo`; in hexdbg's it is `null`, because
  evaluating `Delegate.Method` populates that cache field. Same for the `Static members`
  node, where netcoredbg lists static properties by running their getters. `gap` on
  hexdbg for the properties (Phase 3), the side effect recorded in the note.
- **Diagnostic quality, in both directions.** 109 expressions both arms refuse where
  netcoredbg names the fault (`CS0019: Operator '<<' cannot be applied to operands of
  type 'decimal' and 'decimal'`, `CS0023`, `CS1519`, a bad conversion) and hexdbg's Phase 1
  refusal is honest but blanket; `gap` on hexdbg, and the bar the Phase 3 evaluator has to
  clear. 12 the other way, `error: 0xADDR`. 16 where both refuse a name and only the
  wording differs (netcoredbg prefixes `error: `; hexdbg says which segment failed and
  why, in the compiler's words: CS0117 no such member, CS0120 instance member through a
  type, CS0119 a bare type name), `expected`.
- **`TestTimeOut()` never returns.** netcoredbg func-evals it, aborts, and reports
  `Evaluation timed out.`; hexdbg refuses the call. Recorded as a Phase 3 requirement: a
  func-eval that does not return needs that abort-and-report path.
- 1,064 are the Phase 3 class already recorded from `nc-generic` (calls, operators,
  literals, `?.`, `??`, properties, `ToString()`), under the same note verbatim; the
  breakpoint, frame-name and paging-hint judgements from the other scenarios carried over
  unchanged. `System.IntPtr` is rendered `nint` by hexdbg and `IntPtr` by netcoredbg, the
  way both render `Int32` as `int`; `expected`.

#### `nc-evalarraysindexers`, `nc-asynclambdaevaluate`, `nc-sizeof`, `nc-extensionmethods`

Same day, same flow: 978 + 107 + 105 + 70 divergences, all adjudicated, two engine
fixes first. Indexing a non-array (`dictis[4]`, `simpleInt[4]`, `span[3]`, `list[999]`) was
refused as "not an array", which is true and not the answer: a type with `get_Item`, or a
string, now says it indexes through an indexer, a property, Phase 3, and anything else
gets C#'s CS0021 with the type named. And the closure lifting from the morning listed a
captured *parameter* twice: Roslyn keeps the parameter's own slot and copies it into the
environment, and the copy is the one the code reads from the capture point on, so a
lifted field now replaces a same-named entry in place, and an environment reached twice
(an inner scope's environment links to the outer one, which is also `this`) lifts each
name once. What the four found:

- **An expression that throws is a successful evaluation to netcoredbg**, again, and now
  measured against the engine: `indexAsString[11]` answers `{System.IndexOutOfRangeException}`
  with `success: true`, `dictis[5]` a `KeyNotFoundException`, an indexer on a null a
  `NullReferenceException`. 24 expressions. hexdbg does not run the indexer (Phase 3), or
  for the null refuses before any call. `gap` on both, and the Phase 3 contract restated:
  `success: false`, the exception's type and message.
- **`Item` is an indexer, and netcoredbg calls it as a property.** Expanding `SimpleInt`,
  its subclasses, a `List<T>` or a `Dictionary<K,V>`, netcoredbg lists every property and
  evaluates each getter; for `Item` that is a call with no arguments, so the row reads
  `{System.Reflection.TargetParameterCountException}`, once per declaring class in the
  hierarchy. The hand-written suite had this as a race (`flaky`); the ported corpus shows
  it is the default for any type with an indexer. `gap` on hexdbg for the properties it
  does not list; the exception rows are recorded as netcoredbg's own.
- **The bottom of a thread-pool stack, third arm.** At an async continuation hexdbg lists
  `ThreadPoolWorkQueue.Dispatch()` and `Thread.StartCallback()` below `WorkerThreadStart`,
  exactly as sharpdbg does; netcoredbg ends the list at `WorkerThreadStart`. Two arms
  against one now. Still `expected`, keyed on the count, as the sharpdbg pairing was.
- `sizeof(...)`, extension-method calls (`lists.ElementAt(0)`) and the rest are the Phase 3
  class; `sizeof(a)` on a variable and `sizeof(abcd)` on nothing are netcoredbg
  diagnostics against a blanket refusal, the diagnostic-quality gap on hexdbg.

#### The ported stepping tests, with hexdbg

`nc-stepping` (131 steps from the entry point, just-my-code and step filtering on) and
`nc-nojmcnofilterstepping` (152, both off), 2026-09-02. The first arm to run these chains
at all: sharpdbg never does (`stopAtEntry`, sharpdbg#47). **Both chains now land on the
same marker as netcoredbg at every one of their 283 steps**, and the only judgements are
the frame-name rule and the pending-breakpoint wording. Getting there was six defects in
hexdbg's stepper, each visible as the chain shifting, each fixed the same day:

- **A step that ends on a breakpointed line arrived twice.** The runtime delivers a
  `Breakpoint` callback and a `StepComplete` for the same synchronisation point, each
  needing its own `Continue`; reporting the first and continuing for the second handed
  the client two stops for one and ate its next step. netcoredbg drains with
  `ICorDebugProcess::HasQueuedCallbacks` before acting; hexdbg now holds the stop while
  the runtime says more are queued and reports it once, a breakpoint outranking a step.
  *(Corrected 2026-09-28: the merge never did what this says -- the held stop was dropped by
  a `take()` inside an `if let` whose pattern failed, so the step's reason won by accident,
  and asking about every thread merged two threads' hits into one stop. It now asks per
  thread, and a step that ends on a breakpointed line is reported as the step, as both
  oracles report it. See "A lambda parameter inside an argument, `_firstChar`, and the catch
  rule live" and vscode-smoke's README.)*
- **`stepIn` entered `[DebuggerStepThrough]`, `[DebuggerNonUserCode]` and
  `[DebuggerHidden]` methods.** Just-my-code was set per module only; the attributes are
  now applied per type (`ICorDebugClass2::SetJMCStatus`) and per method, as `jmc.cpp`
  does, and with just-my-code off `DebuggerHidden` and `DebuggerStepThrough` are still
  stepped through (not `DebuggerNonUserCode`, which the NoFilter chain enters).
- **A step completes where the runtime stops, not where a source step should.** A
  follow-up state machine now re-issues the step from compiler-generated code inside
  user code (a `finally`'s cleanup, a `using`'s hidden points), from a callee with no
  sequence points (an implicit constructor), from a call's prologue before its first
  point, from a module without symbols when just-my-code is off, and on the return from
  any of those. The same rules as netcoredbg's `ManagedCallbackStepComplete`.
- **A `}` visited twice.** A method whose `using var` disposes at the end has one
  sequence point for `}` before the finally and one after, both the same source span;
  comparing where a step started by IL offset stopped there twice. Spans, now.
- **Step filtering, as an option.** `enableStepFiltering` (default on, as everywhere
  else) steps through property accessors and user-defined operators (`specialname` with
  `get_`/`set_`/`op_`) and resumes the step on the way back. The harness knob is
  `enable_step_filtering`; the porter writes it only when a test turns it off.
- **An IP in hidden code is attributed to the visible statement before it** (`ppdb`'s
  `location`), the rule netcoredbg follows and what a caller's return address usually
  needs; the stepper asks `at_hidden` separately. Before this, the frame after
  `Dispose` returned into a `using`'s finally, and an async method's own frame below its
  continuation, reported line 0 and no source.

At that point the two async chains (`nc-asyncstepping`, 45 steps, and
`nc-nojmcasyncstepping`, 14) did not carry the arm: hexdbg had no async-aware stepping,
and a step over an `await` returned from `MoveNext` into the runtime and ran to the next
breakpoint. The next section is that work.

`tools/pdbdump` (C#, `System.Reflection.Metadata`) prints a method's sequence points and
async stepping information; it is what settled the `}` and finally questions above.

#### Async-aware stepping: `nc-asyncstepping` and `nc-nojmcasyncstepping`, with hexdbg

2026-09-02, night. The two async chains carry the arm now: **all 45 steps of
`nc-asyncstepping` and all 14 of `nc-nojmcasyncstepping` land on netcoredbg's marker with
netcoredbg's stop reason**, the step-outs of an async method and the steps over its last
line included, and the only judgements on the hexdbg pairing are the three already
recorded for the other continuation-bearing scenarios: the frame-naming rule, the two
frames hexdbg lists below `WorkerThreadStart` on a pool thread, and breakpoints verified
before launch (485 and 143 divergences). The first four-arm run matched all 45; the NoJMC
chain took two stepper corrections, below.

What netcoredbg does (`stepper_async.cpp`) and what hexdbg does instead, with no
func-eval anywhere:

- **A step over or into an `await`.** `ppdb` reads the async-method stepping information
  Roslyn records for a `MoveNext` (kind `54FD2AC5-E925-401A-9C2A-F94F171072F8`: catch
  handler offset plus one, then per await a yield and a resume IL offset). The step plants
  a breakpoint at the next await's yield offset alongside the ordinary stepper. If the
  stepper completes first the await did not suspend and the breakpoint goes; if the
  breakpoint hits on the stepping thread, the stepper is dropped and one goes on the
  resume offset, and when *that* hits the step is re-issued from there, on whichever
  thread the runtime chose. netcoredbg identifies the state-machine instance with a
  func-eval of the builder's `ObjectIdForDebugger`; hexdbg holds a strong handle on
  `MoveNext`'s `this` (the state machine is a class in a Debug build) and compares object
  addresses, so another instance of the same method resuming is left alone. Same rule for
  "the next await": the first whose yield is at or past the IP, none if the IP is already
  inside an await's plumbing.
- **A step out of an async method**, and a step over or into at or past its last user
  line, which netcoredbg turns into a step out. netcoredbg func-evals
  `SetNotificationForWaitCompletion` on the builder's task and breaks in
  `Task.NotifyDebuggerOfWaitCompletion`, which the awaiting caller's `GetResult` calls;
  a step out from there returns into the caller's `MoveNext` after the resume label.
  hexdbg plants a breakpoint at the method's *completion* instead, the hidden sequence
  point after its last visible one (where `<>1__state = -2` and `SetResult` run) and the
  catch handler (where `SetException` does), filtered on the instance. When it hits: a
  frame with user code waiting below means the caller ran `MoveNext` synchronously and
  has not awaited yet, and a plain step out reaches it mid-statement; otherwise the
  awaiting caller's continuation runs inline inside `SetResult`, and a just-my-code step
  *in* over the trailer goes through the runtime and stops at the caller's `MoveNext`
  entry, where the existing prologue follow-up carries it through the state dispatch to
  the resume label. That is hidden code, reported as the visible statement before it: the
  `await` line, which is where netcoredbg stops too, with the same continuation stack
  under it. A step out that lands in compiler-generated code by that route is an arrival,
  not a reason to step out again. `async void` (no task for anyone to await) gets an
  ordinary step out, as in netcoredbg. The limitation, stated: if the continuation is not
  run inline (`RunContinuationsAsynchronously`, a synchronization context) the step-in
  through the runtime completes only when this thread next enters user code, where
  netcoredbg's breakpoint is thread-agnostic. Not in this corpus; a scenario for it
  would record it as a gap.

Two things the NoJMC chain corrected in the stepper, both visible only with just-my-code
off, both now matching netcoredbg's mechanism rather than approximating it:

- **A step's IL range ends at the next *visible* sequence point** (netcoredbg's
  `GetStepRangesFromIP`), not the next point of any kind. Ending it at a hidden point made
  a return from a callee inside the statement (`GetAwaiter`, in the `await`'s own
  expression) complete on that point with reason `STEP_RETURN`, which the follow-up rules
  rightly treat as an arrival when nothing was filtered: the step stopped on the line it
  started from. With the range reaching the next visible point, the await's plumbing is
  inside it and the yield breakpoint is what ends the step.
- **The runtime's stepper is a just-my-code stepper whatever the session's setting**, as
  netcoredbg's always is, and every module with symbols carries the runtime's JMC status
  (the attributes are applied only with the setting on). The runtime then steps *through*
  code without symbols into the next method that has some. hexdbg's earlier rule for a
  symbol-less callee, "step out and resume on the way back", skipped whatever that callee
  called: `AsyncTaskMethodBuilder.Start<T>` runs an async method's whole first segment,
  so a `stepIn` on `await test_attr_func2()` (a `[DebuggerNonUserCode]` method the NoJMC
  chain expects to enter) came back on the next line instead of at its `{`. A method with
  symbols but no visible sequence points (a kickoff, an implicit constructor) is now
  stepped across with one range over its whole body rather than one IL instruction at a
  time (forty `StepComplete`s per kickoff, before).

Findings:

- **netcoredbg's landing after an async step out is after the caller's `GetResult`, not
  at the resume label**: `NotifyDebuggerOfWaitCompletion` is called from
  `TaskAwaiter.HandleNonSuccessAndDebuggerNotification`, i.e. from the awaiting caller's
  own frame, so the step out that follows returns into the caller by `STEP_RETURN`, in
  hidden code, and the line shown is the previous visible statement. hexdbg arrives a few
  IL bytes earlier by a different route and shows the same line; the next step from
  either place lands on the same statement.
- **The `}` of an async method is where "step over" becomes "step out" on both arms**
  (netcoredbg: `ipOffset >= lastIlOffset`), and the two `}` steps in `nc-asyncstepping`
  (`test_func2_step4`, `test_async_void2`) land where netcoredbg lands because of it.
  With the conversion, the `test_async_void2 -> test_async_void3` landing recorded
  earlier as a netcoredbg peculiarity is what a plain step out of an `async void` on a
  pool thread does on both arms: the thread's next user code is the main continuation
  after `Task.Delay(5000)`, and the breakpoint there wins.

`HEXDBG_TRACE=<file>` makes the engine append one line per runtime `StepComplete` (reason,
frame, IL offset, what the follow-up decided) and per async breakpoint; every stepper
question in this section was answered from that trace in one run each.

### sharpdbg 0.1.17: both reports fixed, the pin bumped

Upstream closed sharpdbg#47 (`stopAtEntry` ignored) and sharpdbg#48 (`setVariable` ends
the process) on 2026-09-01, "resolved, available in 0.1.17". The pin moved from `c182eb2`
to `293d77f` (2026-09-02) the next day and the whole suite re-ran: 516 value-keyed
judgements re-opened by themselves, exactly the ones written against the two bugs, and
were pruned; nine scenarios needed new notes; every arm now reports `ok` on all 32.

- **The four ported step chains run on sharpdbg for the first time.** It lands where
  netcoredbg does for the first ten steps of `nc-stepping` and the first 36 of
  `nc-asyncstepping`, async continuations included. Then a `stepIn` on a
  `[DebuggerStepThrough]` method enters it: **sharpdbg honours none of the three debugger
  attributes and has no step filtering**, so from there each chain compares a different
  point on each arm's walk (the same positional cascade the harness accepts everywhere).
  With just-my-code off it also steps into `System.Private.CoreLib` (`Object..ctor`,
  `AsyncTaskMethodBuilder`), attributing source lines to it, where netcoredbg steps only
  in code with a PDB. `gap`, one note per chain.
- **A netcoredbg async step lost.** In `nc-asyncstepping`, a `stepOver` from the `}));`
  closing `await Task.Run((Action)(async () => ...))` has one next statement,
  `await Task.Delay(5000)`. sharpdbg lands there; netcoredbg runs past it to the next
  breakpoint and reports `breakpoint`. Only visible now that a second arm walks the chain.
  `gap` on netcoredbg.
- **`Debugger.Break()` on a line that carries a breakpoint.** netcoredbg suppresses the
  break on the line it just stopped at (its own test asserts this); sharpdbg stops again,
  reason `pause`, because the call executed. Both defensible, `expected`; `nc-break`'s
  chain is one stop apart from there on.
- **The set requests are refused, not fatal.** `"Request 'setVariable' is not supported."`
  with `success: false`, the initialize still saying `supportsSetVariable: false`. The
  process now survives every scenario, so `nc-variables` reaches all four stops and every
  later read of a variable netcoredbg changed differs; one note covers the refusal and
  its consequences. `gap`: sharpdbg still cannot set a value.
- **sharpdbg lifts a lambda's captured variables now (upstream 7175609) and lists a
  captured parameter twice**, from its own slot and from the environment's copy, plus an
  outer environment's names again for a nested lambda. The same defect hexdbg had and
  fixed the same morning. `gap`, worth reporting upstream.

### netcoredbg 3.2.0-1092, .NET 10 vs .NET 9

- **`numbers.Length` fails to evaluate** — *"The name 'numbers.Length' does not exist in
  the current context"* — while `numbers[2]` returns `4` and `names.Count` returns `2`. So
  indexing an array works and a property on a class works, but `.Length` on an array local
  does not resolve. This is baseline behaviour, not a divergence: both arms agree, so the
  harness is silent about it. It becomes a divergence the moment an arm gets it right, and
  it is a concrete instance of the expression-evaluator gap in ROADMAP §4B.
- **None of the three debugger presentation attributes are honoured.** Measured on
  `Shapes`, and the sharpest result the harness has produced so far:
  `[DebuggerDisplay("{Amount} {Currency,nq}")]` renders as `{Shapes.Money}` rather than
  `12.5 USD`; `[DebuggerBrowsable(Never)]` does not hide `Bag.Hidden`; and
  `[DebuggerTypeProxy]` is ignored — `bag` expands to its real members (`Hidden`, `Count`)
  instead of the proxy's `Total`. ROADMAP §4C calls `DebuggerDisplay` the best
  visible-quality return in the project and the precondition for the agent surface being
  useful at all; this is the baseline it would be measured against, now a number rather
  than an assertion.
- Locals expand into implementation internals (`List<string>` shows `_items`, `_size`,
  `_version` alongside `Count`; a `record` exposes its synthesised `EqualityContract`).
  Same §4C / Phase 2 territory — collection views and member filtering.
- `setBreakpoints` answers `verified: false` with *"pending and will be resolved when
  debugging starts"*, because it is sent before `launch` completes. Captured deliberately:
  breakpoint resolution is one of the things §6.1 wants diffed.
- **netcoredbg func-evaluates the `List<T>.Item` indexer during variable expansion**, with
  no index argument, so the getter throws `TargetParameterCountException` — *"Parameter
  count mismatch"* — and the failure surfaces as a child of the collection. Whether the
  func-eval runs at all depends on thread state after `await Task.Yield()`, so the two arms
  disagree roughly 1 run in 8. Quarantined as `flaky` in
  `scenarios/adjudications/asynciter.json`; the timing is noise, but the behaviour is a
  real limitation our engine should not copy.
- **Runtime internals differ between .NET 9 and .NET 10 and both arms report them
  faithfully**: a record's synthesised `EqualityContract` is a `System.Type` whose
  internals moved (`IsInterface` → `IsActualInterface`, member counts, `m_handle`), and
  `Exception` renamed a static (`_COMPlusExceptionCode` → `EXCEPTION_COMPLUS`). Recorded as
  `expected` rules rather than normalised away, so the judgement is visible in a file
  instead of buried in `normalize.py`.

### hexdbg on macOS/arm64: the first run

`hexdbg/` had never been built or run on macOS until 2026-09-02 (M4 Pro, macOS 26.6.2,
.NET 10.0.400 user-local). What that first run cost, in order, so the next platform is
cheaper. **Everything below is re-run green: all 32 scenarios with the hexdbg arm on
`osx-arm64`, `cargo test` 18, dumped to `captures-osx-arm64` and packed.**

**The build failed once, on a name.** The Unix half of `icordebug::proc` declared the
libc `pipe` in an `extern "C"` block and defined its own `pub fn pipe` wrapper in the same
module; Windows never compiles that module, so nobody had seen the collision. The import is
`libc_pipe` now (`#[link_name = "pipe"]`). Nothing else in the Darwin-specific code — the
`dup2` stdio swap, the pipe reader threads, dbgshim's startup callback — needed touching:
`cargo test`'s live launch of `corpus/Basics` passed first time.

**Every stop after an `await` hung, and the cause was a callback with a null app domain.**
`asynciter`, `stepping`, `nc-asynclambdaevaluate` and `nc-asyncstepping` all timed out at
the first stop that a continuation reaches on a pool thread: two `thread started` events,
then silence, no output from the line after the await, no exit. The evidence that settled
it was `sample` on both processes while hung: the debuggee's pool thread was parked inside
`Debugger::NameChangeEvent → WaitSuspendEventsHelper` (the runtime had sent the event and
was waiting to be continued), its main thread was suspended with it, and every hexdbg
thread was idle in a `recv`. A trace added to the session loop (`HEXDBG_TRACE` now logs
every event and every `Continue`) showed the last callback arriving as
`Other, controller=false`: the runtime's `NameChange` for a pool thread's `.NET TP Worker`
name came with a **null `pAppDomain`** on macOS/arm64, where on Windows the same callback
carries the app domain. The callback thunk's `take!` bailed on the null pointer, emitted
`Other` with no controller, and the controller thread had nothing to call `Continue` on.
The fix is a contract rather than a special case: **every managed callback synchronises
the runtime and gets exactly one `Continue`**, so the session now falls back to the process
itself (`ICorDebugProcess` is an `ICorDebugController`) whenever a callback's own controller
pointer is null. Three null-app-domain `NameChange`s per `asynciter` run, one per pool
thread. Why the pointer is null there is not known; the fix does not depend on the answer.

**An unloaded type's static reads as `E_FAIL` here, not `CORDBG_E_CLASS_NOT_LOADED`.**
`nc-evaluate` stop 4 asks for `test_nested_3.nested_static_i`, a static of the one type
the program never touches. On Windows `GetStaticFieldValue` answers
`CORDBG_E_CLASS_NOT_LOADED` and hexdbg turns that into its "no storage yet, Phase 3"
refusal (recorded as `gap`); on macOS the same call answers a bare `E_FAIL` and the
refusal named the HRESULT instead, re-opening the two entries. Every loaded-but-
uninitialised static there reads as 0 on both platforms, so the `E_FAIL` is specific to
the unloaded case; `static_read_error` maps it to the same refusal, for that one call only.

**sharpdbg's line numbers for runtime frames are per platform, because it decompiles.**
`nc-nojmcasyncstepping`'s sharpdbg arm, with just-my-code off, lands in
`System.Private.CoreLib` (the recorded gap) and attributes a source line, column and file
to every runtime frame — it generates a PDB by decompiling the assembly into
`SharpIdeSymbolCache`. CoreLib's IL is platform-specific, so the decompiled lines are too:
`ExecutionContext.RunInternal` is line 168 on win-x64 and 174 on osx-arm64, and the 39
value-keyed entries recorded on Windows all re-opened here. They are recorded again with
this platform's values under the same note and verdict. **This is the one kind of
judgement that cannot be portable** — the value itself is not — and it is still recorded
as entries rather than a rule over runtime frames, because such a rule would also hide a
real landing change. The cost is one set of entries per platform; the harness says which
set matched.

**netcoredbg lists one frame fewer in a pool thread's stack on macOS.** At steps 34 and
35 of `nc-asyncstepping` netcoredbg reports 10 frames on osx-arm64 against the 11 it
reported on win-x64: it omits `Task.ExecuteWithThreadLocal()` here. hexdbg (12) and
sharpdbg (13) list the same counts on both machines, and both list that frame. Two arms
against one, and a debugger answering differently per platform — exactly the shape the
platform axis exists to catch, found here because the count entries are value-keyed and
re-opened. Recorded per platform under the existing pool-thread-bottom-frames notes.

**The stepping race is here too, and is still a race.** `stepping`'s runtime pairing hit
the async-continuation flake (12 frames against 5, six untriaged counts) on one run of
three, while a Docker image pull was loading the machine, and was green on the other two.
That is the rule's own description — load-sensitive, the count deliberately visible once
per affected stop — so nothing was added; the dumped run is a clean one.

Two resume facts, both in `NEXT.md`: `refs/` is per machine, so the Mac's sharpdbg was
still the `c182eb2` build with the `setVariable` exit (sharpdbg#48) until
`get_sharpdbg.py --update` was run; and `tools/ci_local.py --docker` names its row after
the daemon's architecture now, so this machine dumps `captures-linux-arm64`.

**The `linux-arm64` row, from a clean clone in a container (same night).** `tools/ci_local.py
--docker` on the M4 builds the image and runs the suite from a bare clone inside it;
`get_netcoredbg.py` and `get_sharpdbg.py` both worked from nothing on arm64 Linux, which is
the fresh-machine guarantee the hosted matrix used to give. **Second run: all three arms,
32 of 32 captured and dumped to `captures-linux-arm64`, every divergence judged, all 32
green from the dump.** What the two runs found:

- **A missing arm makes the whole scenario unavailable, not thinner.** The first image had
  no Rust, so hexdbg was `SKIP` and every one of the 18 scenarios that carries it exited
  `unavailable`, undiffed and undumped: 14 of 32. Honest, and the opposite of a silent
  green, but not a row. The image now installs a minimal Rust toolchain and the
  `Microsoft.Diagnostics.DbgShim.<rid>` package for the container's own architecture
  (`HEXDBG_DBGSHIM` points at it), and the script builds hexdbg before the suite.
- **netcoredbg composes a pool thread's stack differently on every platform it has run
  on.** On linux-arm64 with .NET 10 it lists `Thread.StartCallback()` at the bottom and
  *omits* `ThreadPoolWorkQueue.Dispatch()` (and `TimerQueue.FireNextTimers()` under a
  timer), where with .NET 9 there, and with both runtimes on win-x64 and osx-arm64, it
  lists `Dispatch` and ends at `WorkerThreadStart`. hexdbg and sharpdbg list `Dispatch`
  and `StartCallback` on every platform and runtime, so the omission is netcoredbg's
  walker, not the runtime. Every re-opened count and positional-name entry in
  `asynciter`, `nc-asynclambdaevaluate`, `nc-asyncstepping`, `nc-nojmcasyncstepping` and
  `nc-unhandledexception` was this, on all three pairings; recorded per platform under the
  existing bottom-of-the-stack notes. hexdbg's own counts match its osx-arm64 run.
- **sharpdbg emits stack-less `stopped` events far more often on Linux.** The capture
  tolerates a few (the recorded intermittent one during `nc-evaluate`), but on linux-arm64
  sharpdbg produced 92 of them across `nc-stepping`'s 131 steps, and past the limit of six
  in `stepping` and `nc-evaluate`, where the capture gives up (`PROBLEM`). Each skipped one
  shifts every later landing against the script, so 261 markers, reasons and frames in
  `nc-stepping` are one consequence, recorded as one `gap` class on sharpdbg, linux-arm64
  only. Worth an upstream report with a DAP log taken in the container; not filed yet.
  **Update 2026-09-09: a second full container run, transcripts on, produced none, so the
  report is not filed and the entries are pruned** ("The platform axis, the Mac's half").
- **One failure, seen once, explained the next session.** In the full-suite container run
  hexdbg's `nc-variables` arm answered `stackTrace` with "the program is running" at
  stops 2 and 3 after reporting each as `stopped`, and three isolated re-runs were green.
  It was not hexdbg's stop reporting: see "A stopped event delivered twice" below.

### Six more ported scenarios as hexdbg arms, and a stopped event delivered twice (2026-09-03, Mac)

`nc-enum`, `nc-env`, `nc-evalnotenglish`, `nc-breakpoint`, `nc-breakpointwithoutstop` and
`nc-disconnect` now carry the hexdbg arm, all green on osx-arm64. Five of them cost nothing
but the two judgements every hexdbg pairing carries (the pending-breakpoint answer, the
frame-name rendering). `nc-enum` found one bug and asked one question:

- **A `[Flags]` value was composed in declaration order.** `enum3` declares
  `append = 4, write = 2, read = 1` in that order, deliberately (the upstream comment:
  "check that debugger care about enum sequence in case of flags attribute"), and hexdbg
  rendered `read | write | append` as `append | write | read`. Both oracles render it the
  way `Enum.ToString` does: members taken by value, largest first, so a combined member
  (`ReadWrite = 3`) wins over the bits it covers, listed ascending. `flags_text` in
  `values.rs` does that now, with a unit test for both properties.
- **An enum is a leaf on hexdbg and a tree on both oracles.** netcoredbg and sharpdbg
  expand an enum-typed local to its `value__` backing field (the number) and netcoredbg
  adds a `Static members` node listing the constants; hexdbg gives the member name and no
  children. Recorded `expected`, per local (84 fingerprinted entries), as a presentation
  choice: the value text agrees on all 42 locals including the Flags compositions, and
  the number is the evaluator's job (a cast, Phase 3), not the tree's. The entries re-open
  the day hexdbg decides otherwise.

**A stopped event delivered twice.** The container run was repeated with `HEXDBG_LOG` and
`HEXDBG_TRACE` on, the whole suite, with the host running its own suite alongside for
load. Four scenarios failed, all in the hexdbg arm and all with one signature —
`stackTrace failed: 'the program is running; this request needs it stopped'` at the stop
after a step, then every later stop one behind: `stepping`, `asynciter`,
`nc-asyncstepping`, `nc-nojmcasyncstepping`. The `nc-variables` failure above has the same
shape. The DAP log settled it in one reading: **there was no stray event.** For the step
before each failure hexdbg's event thread had written the `stopped` a few microseconds
*before* the request thread wrote the `next` response (the response carries the lower
seq, taken before the write). The harness's `wait_event` found that event in its
seen-list and handed it out; but the same dict was still in its wake-up queue, and the
next wait, finding nothing in the seen-list, took it from the queue and handed it out
again — so `stackTrace` was asked of a running program, and every later `stopped` was
matched to the wrong step. Two fixes, both with a control:

- `dapclient.wait_event` delivers each event exactly once: the seen-list is what is
  pending, the queue only the wake-up, and an event that comes out of the queue after it
  was taken from the seen-list is skipped. An event that is not the one being waited for
  now stays available instead of being dropped. `test_diffing.py` has both as controls,
  and the old code fails the first.
- hexdbg holds the wire across a resume-class request (`continue`, `next`, `stepIn`,
  `stepOut`, `pause`) so the response goes out before the `continued` and `stopped` the
  resume produces — which DAP specifies for the step requests ("the debug adapter first
  sends the response and then a stopped event") — and takes seqs under the same lock so
  seq order is wire order. Safe because the engine never waits on the event thread (its
  event channel is unbounded).

Two things follow. Neither oracle ever tripped this because both answer the step request
before they stop, so the harness bug was invisible for the whole hand-written and ported
suite until an adapter with a different, still legal, ordering ran under enough load to
lose the race. And the `nc-evaluate` `flaky` rule that quarantines "sharpdbg
intermittently emits an extra `stopped` event with an empty stack" (seen once in eight
runs) is possibly this same bug wearing sharpdbg's answer to a running-program
`stackTrace`; it is left as recorded, since it was judged on a capture with no DAP log,
and the exactly-once client is the check — if it never recurs, prune it.

### The last eight ported scenarios as hexdbg arms: all 32 carry it (2026-09-03, Windows)

`nc-nojmcbreakpoint`, `nc-threads`, `nc-funcbreak`, `nc-break`, `nc-unhandledexception`,
`nc-exceptionbreakpoint`, `nc-nojmcexceptionbreakpoint` and `nc-attach` now run
hexdbg/net10.0, green live on win-x64, so every scenario in the suite runs all four arms.
They were dumped in the same full-suite run that refreshed `captures-win` (the runner
loads a scenario when it reaches it, so arming them mid-run put their first win-x64
captures in the archive), triaged per class with `--from-dump`, and confirmed live. No
engine change was needed. What the harness captures on these eight today is the generic
surface — one breakpoint stop, its stack, scopes and variables; `nc-break`'s entry-step
chain — because the surfaces the tests are about upstream (exception filters, function
breakpoints, the thread list, attach) are not captured yet; that is "Do these next" item 1
in `NEXT.md`, and each of these scenarios becomes a real diff of its own surface the day
its knob exists. Fifty fingerprinted entries and eight rules, in four classes, three of
them the ones every hexdbg pairing carries:

- **The pending-breakpoint answer and the frame-name rendering**, on all eight, the notes
  reused verbatim from `nc-enum`. The just-my-code case worth naming: `nc-nojmcbreakpoint`
  puts its breakpoint in a `[DebuggerStepThrough]` method and launches with
  `justMyCode: false`; hexdbg stopped there like both oracles, so a user breakpoint in
  not-user code is honoured with the setting off (netcoredbg under the default runs to
  exit, the finding recorded when the test was ported).
- **`Debugger.Break()` on a line that also carries a breakpoint** (`nc-break`). Stopped
  at `break_test2` by the breakpoint, a `continue` on netcoredbg goes on to `break_test3`:
  it suppresses the break on the line it just stopped at, the behaviour its own test
  asserts. hexdbg stops again on the same line with reason `pause`, as sharpdbg 0.1.17
  does: the call executed and the runtime delivered its `Break` callback, and the engine
  reports every stop the debuggee asks for rather than guessing which one the user meant
  (a client that wants the suppression can implement it; one that wants the stop cannot
  recover it). hexdbg's eleven-step chain is landing-for-landing sharpdbg's, columns
  included — `stopAtEntry`, the `pause` reason, a step over the `Debugger.Break()` inside
  `int i = 0; Debugger.Break(); i++;` landing on the next statement of the same line. From
  the second `continue` on it is one stop behind netcoredbg's, and the 27 positional
  entries are that one difference's consequences, the same count the sharpdbg pairing
  recorded. `expected`.
- **The bottom of a pool thread's stack** (`nc-unhandledexception`, whose breakpoint stop
  is on a pool thread after `await Task.Yield()`): hexdbg lists `Thread.StartCallback()`
  below `WorkerThreadStart`, as sharpdbg does; netcoredbg ends the list there. On win-x64
  netcoredbg lists `Dispatch()`, so the count differs by one here rather than two. The
  existing class, value-keyed on the count.

The full-suite dump with four arms took about 32 minutes on this machine, not the 15
recorded for three; `captures-win.zip` (0.2 MB) is packed for the crossdiff against
`captures-osx-arm64.zip`, which is on the Mac. (Both crossed on 2026-09-05; see "The
platform axis" at the top.)

### Exception breakpoint filters: the first captured surface of the `--all` ports (2026-09-03, Windows)

The third surface that is not a read, and the first of the ones the eight breakpoint-only
ports are about. A scenario can now say which exception filters are in force and when
they change, and the harness captures every stop the program produces under them:

```json
"stops": "until_exit",
"exception_breakpoints": {"filters": ["all"]},
"breakpoints": [
  {"marker": "bp_test_4", "evaluate": [], "exception_breakpoints": [
    {"hit": 1, "filters": [], "filterOptions": [{"filterId": "all", "condition": "System.NullReferenceException"}]},
    {"hit": 2, "filters": [], "filterOptions": [{"filterId": "all", "condition": "!System.Exception"}]}
  ]}
]
```

The scenario-wide set goes out where a client sends it, after the breakpoints and before
`configurationDone`; a breakpoint's list is applied at that breakpoint's stop, after the
stop is recorded and before the resume it governs, and an entry with `hit` applies to that
visit only, because netcoredbg's exception tests loop over the same lines with a different
filter set each time round. `filters` and `filterOptions` are passed through as spelled.
`stops: "until_exit"` runs the program to its end and captures every stop on the way, with
a cap of 200 that is an error, not a truncation: how many stops there are *is the answer*
here, so a budget fixed in advance would hang on the short arm or cut the long one. Every
stop whose reason is `exception` records the event's `text` and the `exceptionInfo`
response (`exceptionId`, `description`, `breakMode`, and `details` cut to `fullTypeName`,
`typeName`, `message`, `evaluateName` and the `innerException` chain; `stackTrace` is a
rendered text the frames already cover). A stop on a line with no `// BREAK:` marker now
carries `line N` as its identity, so the differ can align `stops` when an exception is
thrown in a method the corpus left unnamed; before that, one missing stop turned into a
divergence at every stop after it. Twelve controls in `tests/test_diffing.py` cover the
capture, the hit anchoring (a change sent at the wrong hit is the silent failure: the code
between two stops runs under the wrong filter and the arms still agree), the ordering
against `configurationDone` and the resume, and the refusal path.

`port_netcoredbg.py` harvests the filter changes by walking the checkpoint chain with the
`Context`'s own state (`Reset`, `Add...`, `SetExceptionBreakpoints` sends what is on) and
anchors each change to a breakpoint hit, counted across the chain. Most changes are issued
at a breakpoint stop and anchor there. Six in `VSCodeTestExceptionBreakpoint` and four in
its NoJMC twin are issued at an *exception* stop, which the harness has no knob for, so
they are anchored to the next breakpoint hit and the porter prints each move. That is
faithful only if nothing between the exception stop and that breakpoint throws in a way
the old and new filter sets treat differently; for these two tests it was checked by hand
against the debuggee and it holds (the code between is either nothing, or throws only
`System.Exception` under a filter set that excludes it on both sides). A re-port with
`--force` now keeps the arms a scenario has grown, so the hexdbg arm survives it. Both
scenarios came out with every breakpoint the test sets driven: 12 filter changes over 18
breakpoints and 11 over 17 plus a pre-launch set.

**hexdbg implements the filters** (`session.rs`, `on_exception`): `all` stops at the first
chance, once, even when the runtime reports a first chance and then a user-first chance
for the same throw; `user-unhandled` stops at `CATCH_HANDLER_FOUND` when the handler's
method is not user code by the runtime's own just-my-code status (what `apply_jmc` set
from the symbols and the debugger attributes), the exception was in user code (thrown
there, or `USER_FIRST_CHANCE` seen), and just-my-code is on; an unhandled exception always
stops. The condition grammar is netcoredbg's and vsdbg's, exact full type names, space or
comma separated, `!` negating the list, unit-tested. `exceptionInfo` answers from the
object without a func-eval: `_message` and the `_innerException` chain, `CLR/<type>`,
vsdbg's wording for the description (netcoredbg's too), the `text` of the stop being the
short form. The v1 `Exception` callback no longer stops: with the v2 callback registered
the same exception arrives again with its phase, and netcoredbg calls the v1 one obsolete.
`setExceptionBreakpoints` answers one verified entry per filter and the capabilities
advertise the two filters with conditions. **hexdbg's chain is netcoredbg's at every one
of the 63 and 53 stops** -- reason, marker, `breakMode`, `exceptionId`, `text`, and the
details, inner chains included -- on the first run with the filters in.

What the two scenarios found, 1,417 divergences judged in eighteen classes (the runtime axis
is one: `_ipForWatsonBuckets`, a code address rendered as a decimal integer, a rule):

- **sharpdbg never stops for `user-unhandled` here.** Its rule is netcoredbg's, but it
  honours none of the debugger attributes (recorded at the 0.1.17 bump), so the
  `[DebuggerNonUserCode]` wrappers whose catch blocks make nine stops user-unhandled are
  user code to it and the exception is simply handled: 54 stops against 63. The upstream
  test would fail at its first `WasExceptionBreakpointHit(..., "userUnhandled", ...)`.
  `gap`, one members divergence thanks to the marker alignment. Filed as
  [sharpdbg#49](https://github.com/MattParkerDev/sharpdbg/issues/49) with a reduced repro.
- **sharpdbg reports no inner exceptions**: `details.innerException` is an empty array at
  the two stops whose exception wraps another, and its description has no inner line;
  netcoredbg and hexdbg list the chain with each type and message. The upstream test
  asserts exactly this. `gap`. Filed as
  [sharpdbg#50](https://github.com/MattParkerDev/sharpdbg/issues/50) with a reduced repro.
- **sharpdbg's exception stop carries no `text`** (the stop banner has only the reason),
  and at the unhandled stop its description keeps the first-chance wording while its
  `breakMode` says `unhandled`. Both `gap`.
- **The message is a policy.** sharpdbg reports `Exception.Message`, the property, so a
  `new Exception()` shows the getter's synthesised default; netcoredbg reads the `_message`
  field, null there, and omits it; hexdbg reads the field too (no func-eval in Phase 1).
  Both defensible, `expected` per stop. The Phase 3 question is the same one as the
  type-initializer finding in `nc-evaluate`: whether the debugger runs code to answer.
- **netcoredbg's "Innermost exception" names the direct inner one**: at the
  `ArgumentOutOfRangeException` wrapping a `NullReferenceException` wrapping an
  `Exception`, it says `System.NullReferenceException` (its code reads one level down);
  hexdbg walks the chain. `gap` on netcoredbg.
- **netcoredbg lists an unwound frame again**, the `graphs.json` finding at a nested
  catch: stopped at `bp_test_14` inside the catch of `bp_test_13` it lists `Main` twice,
  the catch frame and the try frame below it; sharpdbg and hexdbg list the one live
  frame. `gap` on netcoredbg.
- **netcoredbg disambiguates a shadowed property** (`Message (System.ArgumentException)`
  and `Message (System.Exception)` under `$exception`); sharpdbg lists two members both
  named `Message`. `gap` on sharpdbg.
- The optional `breakpoints` array of the `setExceptionBreakpoints` response: netcoredbg
  omits it (vsdbg too, its source says), sharpdbg answers `[]`, hexdbg one verified entry
  per filter; and `innerException: []` against absent. All `expected`.
- **hexdbg has no `$exception`** in Locals at an exception stop (Phase 2, the recorded
  gap from `graphs.json`), and the usual pending-breakpoint answer.

Two things this leaves open. The anchoring of a filter change to "the next breakpoint
hit" is a porter judgement that has to be re-checked by hand for any new test with a
change issued at an exception stop; a `hit` on an exception marker would remove the
judgement, and is worth adding when a test needs it. And `until_exit` runs the program
past the unhandled stop, so what each arm does *after* the process dies of it (exit code,
a `terminated` before or after `exited`) is not recorded; upstream terminates there.

### Function breakpoints: the second captured surface (2026-09-04, Windows)

`setFunctionBreakpoints` by name, the surface `VSCodeTestFuncBreak` is about and
`VSCodeTestBreakpointWithoutStop` also uses. A scenario carries the whole script of
them, in the order a client would send them:

```json
"breakpoints": [],
"stops": "until_exit",
"function_breakpoints": [
  {"breakpoints": [{"name": "funcbrackpoint1"}, {"name": "funcbrackpoint6(int)", "condition": "i==5"}]},
  {"breakpoints": [{"name": "funcbrackpoint1"}, {"name": "funcbrackpoint6(int)", "condition": "i>10"}]},
  {"at": "br3", "hit": 1, "breakpoints": [{"name": "funcbrackpoint1"}, {"name": "VSCodeTestFuncBreak.Program.funcbrackpoint5(string)"}]}
]
```

An entry without `at` goes out before `configurationDone`, after the line breakpoints,
each one recorded with its request and its answer -- the upstream test sends two, the
second changing one condition, and what an adapter says to the re-set is part of the
record. An entry with `at` goes out at that marker's n-th breakpoint stop, after the stop
is recorded and before the resume. The anchor is a *marker*, not a declared breakpoint,
because the stop a function breakpoint produces is on a line the scenario set nothing on;
the hit count now covers every breakpoint stop rather than the declared lines only, which
the controls pin (a set that never went out because its anchor was undeclared is the
silent failure: the arms agree about a run under the wrong breakpoints). Each answer keeps
`verified`, `line` and `message`; each request passes `name` through as spelled, since how
an adapter reads `Method`, `Type.Method`, `Ns.Type.Method`, `Method(int)` is under test,
and `condition` only when given. Seven controls in `tests/test_diffing.py`.
`port_netcoredbg.py` harvests the chain from the `Context`'s own list (`AddFuncBreakpoint`
appends, `RemoveFuncBreakpoint` drops the first entry with that name, `SetFuncBreakpoints`
sends the list) and anchors each send the way exception-filter changes are anchored; the
two harvests share `_anchor_sets`, and both exception ports came out byte-identical after
the refactor. A test with either knob is now ported as the same run-to-exit shape.
`nc-funcbreak` came out with no line breakpoints at all: six names over three sets, the
five stops all from function breakpoints. `nc-breakpointwithoutstop` gained its
`testfunc` set, anchored at `bp` (upstream sets it while the program is *running*, during
a `Thread.Sleep`, which is what that test is about and which the harness has no knob for;
the porter prints the move, and setting a breakpoint into a running process stays
uncaptured).

**hexdbg implements the request** (`breakpoints.rs`, `condition.rs`). A name is read the
way netcoredbg reads it: `[Module!]Ns.Type.Method[(params)]`, the dotted segments matched
as the *trailing* segments of the method's `Ns.Type.Method` (so `Method` finds it in every
type and `Type.Method` in every namespace), generic arity suffixes ignored, and a
parameter list, when given, matched against the signature's types as C# spells them
(`System.Int32` folds to `int`). Names need metadata, so nothing binds before a module
loads; every module with symbols is searched as it loads, one request can bind to several
methods under one id, and the breakpoint goes on the method's first visible sequence
point, the line the stop then reports. A re-set keeps the id and the bindings of a name
still present and takes its new condition, as netcoredbg does; a name no longer present is
unbound. The response gives the bound line once bound, and while pending says so. The
condition is the one operator grammar Phase 1 evaluates, because a condition is a gate on
a stop and not an expression a client displays: comparisons, `!`, `&&`, `||` and
parentheses over literals and whatever the Phase 1 evaluator resolves, compared by value
(an `int` against an integer numerically, a `char` by code point, a `string` by contents,
`null` by nullness; two references are Phase 3 and are refused). It is evaluated in the
callback on the stopping thread's top frame. A condition that cannot be evaluated *stops*
and says why on the breakpoint, netcoredbg's and vsdbg's answer, rather than passing a
breakpoint the user set. A line breakpoint and a function breakpoint on the same offset are
reported together in `hitBreakpointIds`. Unit tests cover the name grammar and the
condition grammar. **hexdbg's chain is both oracles' on the first run**: five stops on
`nc-funcbreak`, `br1 br2 br3 br5 br7`, the removed `funcbrackpoint4` not stopping, the
condition re-set to `i>10` not stopping at `funcbrackpoint6(5)`, `z<10` stopping at
`funcbrackpoint7(5)`; two on `nc-breakpointwithoutstop`.

What the two scenarios found, 60 divergences in four classes, one new:

- **netcoredbg answers `line: 0` on every function breakpoint**, pending or bound: its
  `Breakpoint` JSON always carries a line and a function breakpoint has none to give, so
  `0` is a placeholder, not a line a client can show under `linesStartAt1`. sharpdbg omits
  the field; hexdbg omits it while pending and reports the bound line. `gap` on netcoredbg,
  value-keyed so a wrong bound line on our side re-opens it.
- A function breakpoint set before launch cannot bind, and every arm says `verified:
  false`: netcoredbg with nothing else, sharpdbg with "not been processed", hexdbg with
  "pending until a module with symbols loads". The existing pending-message rule covered
  the sharpdbg pairing; `expected` for hexdbg.
- The two known classes at new paths: sharpdbg's missing `Locals` scope on a frame with
  no locals, and its array rendering without braces (`args` at the `bp` stop that
  `nc-breakpointwithoutstop` now makes). Both `gap` on sharpdbg, as before.

Not done here, and worth saying: conditions are honoured on function breakpoints only.
`setBreakpoints` still sends no `condition` from the harness and hexdbg still advertises
`supportsConditionalBreakpoints: false`; the gate is one call away from a line breakpoint
once a scenario asks for it. `hitCondition` is accepted and ignored (until 2026-09-25, when
hit counts and logpoints were built; the harness sends both since 2026-09-28, `gates`).

### The thread list (2026-09-04, Windows)

The last of the three surfaces the `--all` ports are about, and the thinnest upstream:
`VSCodeTestThreads` asserts one thing, that the thread a stop was reported on is in the
`threads` list. A scenario says `"threads": true` and every stop records the list as a
client's Threads pane would show it: the `count`, the `names`, and `stopped`, the name of
the thread the stop was reported on, `None` when it is not listed (the upstream failure
mode: a client that cannot find the stopping thread shows no stack). Ids are the OS ids
on every .NET adapter and the normaliser already strips them. The names are **sorted**,
the one place the capture gives up an ordering on purpose: DAP does not order the list,
and netcoredbg's order is its OS-thread-id order, different on every run (its two runtime
arms disagreed with each other on the first run). Four controls. The porter sets the knob
for a test that reads the list (`isThredInThreadsList`). The upstream debuggee is one
line and one thread, so `corpus/Threads` and `scenarios/threads.json` add a hand-written
one: a worker the program named, a worker it did not, both parked on a managed wait at
`both_waiting`, both joined at `after_join`.

**hexdbg names threads the way netcoredbg does** (`session.rs`, `Request::Threads`): the
managed `Thread._name` field when the program set one (the field, not the property: no
code runs on a thread that may be anywhere), else "Main Thread" for the first thread the
launched process created, else "<No name>". Before this its names were `Thread #<os id>`,
which is what sharpdbg#40 was filed about on the other side. The list is the threads the
runtime announced with `CreateThread`, as netcoredbg's is. **hexdbg's list is
netcoredbg's at every stop of both scenarios**, count, names and the stopping thread's
name. The engine's integration test now asserts the stopping thread is "Main Thread".

What the two scenarios found, 34 divergences in eight classes, four of them the standard
ones a new hand-written scenario carries (sharpdbg's paging hints and pending message,
frame naming, hexdbg's early-verified breakpoints), one the runtime axis (a
`System.Threading.Thread` expands to 22 members on .NET 10 and 20 on .NET 9 under
netcoredbg), one hexdbg's usual Phase 1 fields-only expansion of that object, and two
about sharpdbg's list, both `gap`:

- **sharpdbg names the thread running `Main` "<No Name>", and names another thread "Main
  Thread".** Its rule is managed thread id 1; on .NET Core that id belongs to whichever
  thread created a managed `Thread` object first, and here it is a runtime thread, so at
  `after_join` sharpdbg's list reads "Main Thread" for a thread with no frames and "<No
  Name>" for the one that stopped in `Main`. Both scenarios show it, the one-line upstream
  debuggee included. netcoredbg's rule, the first `CreateThread` of a launched process, is
  the right one and is what hexdbg does. Confirmed by a raw probe with a `stackTrace` per
  listed id; the upstream report is drafted.
- **sharpdbg lists one thread more at every stop**: a runtime thread with no managed
  frames and no `CreateThread` callback (`stackTrace` answers nothing for it), as "<No
  Name>". A row a client cannot show a stack for.
- The fallback name's spelling, "<No name>" against "<No Name>": `expected`, wording.

### Conditional line breakpoints, and the breakpoint script (2026-09-04, Windows)

`VSCodeTestBreakpoint` is not a test about six breakpoints; it is a test about the
`setBreakpoints` *script*: six set before launch, three of them with conditions meant to
fail; one removed at the first stop; two added with conditions at the third and one
condition changed by a second send in the same stop; five added inside attributed methods
at the fifth. The port drove `bp1`. Two knobs make it drivable whole. A breakpoint entry
may carry a `condition`, sent in the initial `setBreakpoints` (and only where given, so
every older capture is unchanged), and a scenario may carry `breakpoint_changes`, each
entry the document's whole new set re-sent at a marker's n-th stop, after the record and
before the resume, recorded with its request and its answers (`breakpoints_set` on the
stop). A `breakpoint` event that carries a *message* is recorded at the next stop
(`breakpoint_messages`); an adapter reports a condition it could not evaluate that way
and it is the whole of what a user sees, while resolution events without a message are
each adapter's own noise and are not kept. Four controls. The porter harvests the
`Context`'s list (`AddBreakpoint(trace, name[, condition])`, `RemoveBreakpoint`,
`SetBreakpoints`) through the same anchoring as the other two scripts; a set sent before
the first stop is the initial set, since nothing can be hit before it. A breakpoint-only
chain that changes its set, conditions one, or asserts hits on more than one marker is
now ported as a run to exit over the whole script: that flipped `VSCodeTestBreakpoint`
(six stops) and `VSCodeTestNoJMCBreakpoint` (four, where the port drove one), and left
every other scenario byte-identical.

**hexdbg**: a `condition` on a line breakpoint runs through the same gate as a function
breakpoint's (`condition.rs`), `supportsConditionalBreakpoints` is advertised, and a
breakpoint is now skipped at bind by netcoredbg's rule (`skipped_by_jmc`): a method the
debugger attributes take out of user code, and a `[DebuggerHidden]` method even with the
setting off. The attributes are read from metadata, not from the runtime's per-function
just-my-code status: on attach that status answered false for an already-running `Main`
once in three runs and the breakpoint was declined, which is how the attach scenario
found this before it shipped (netcoredbg's own comment calls the query unreliable on an
unsynchronised process). Skipped means unbound, answered `verified: false` with a message that says
which attribute and why, or a `breakpoint` changed event saying so when the module loads
after the PDB had already answered verified. Before this hexdbg stopped at all five
attributed breakpoints under just-my-code and in the hidden method without it.
**hexdbg's chain is netcoredbg's on both**: `bp1 bp3 bp5 bp_cond_fail_1 _2 _3`, the removed
`bp2` and the re-conditioned `bp4` not stopping, `bp5`'s `i>10 || z==0` stopping on `z`,
each failing condition stopping with a message; and `BREAK_ATTR1 2 4 5` with `3` hidden.

What the two scenarios found:

- **sharpdbg passes a breakpoint silently when its condition cannot be evaluated**: it
  stopped at `bp_cond_fail_1` (a non-boolean) and ran past `bp_cond_fail_2` (a name that
  does not exist) and `bp_cond_fail_3` (an exception during evaluation), with no event and
  no message; netcoredbg and hexdbg stop at all three and say why on the breakpoint. The
  upstream test would fail at its second `WasBreakpointHit`. `gap`; the upstream report is
  drafted next to the thread-list one.
- **sharpdbg stops inside every attributed method**, the five under just-my-code and the
  hidden one without it: the debugger-attribute class recorded at the 0.1.17 bump, now
  with breakpoints as well as steps. `gap`.
- **netcoredbg's message for a breakpoint it skips under just-my-code is wrong**: "The
  breakpoint will not currently be hit. No symbols have been loaded for this document",
  for a document whose symbols it had just bound seven other breakpoints through. hexdbg
  names the attribute. `gap` on netcoredbg; the echoed `line` on an unverified answer
  against none is `expected`.
- The failing conditions' wording: netcoredbg names `b` where hexdbg names `a` in
  `a != b` (`expected`, whichever name the evaluator meets first), and for
  `method_with_exc()` netcoredbg func-evals the call and reports the exception object's
  type where hexdbg refuses the call as Phase 3 (`gap` on hexdbg, the usual one; the stop
  and the message are there either way).
- Two adapters announce breakpoint state by event where netcoredbg is silent: sharpdbg
  re-sends every pending breakpoint's "not been processed" message as a `changed` event
  at the first stop, hexdbg sends one `changed` event for the hidden method's breakpoint
  when the module loads and the just-my-code status contradicts the PDB's early answer.
  Both `expected`.
- hexdbg's early-verified answers for the new breakpoints, sharpdbg's missing `Locals` and
  array rendering: the usual classes at new paths.

### Breakpoints set into the running process (2026-09-04, Windows)

What `VSCodeTestBreakpointWithoutStop` is about, and what its port had quietly replaced
with a set at a stop: the test continues from the entry stop, sleeps five seconds while
the debuggee sleeps fifteen, and then sends a line breakpoint and a function breakpoint
with nothing stopped. A scenario says so with `while_running`: after the launch the
harness waits `after_ms`, checks that no `stopped` has arrived (one that has is the run's
error, not a silent set-at-stop), sends the document's set and the function set, and
records both answers under `while_running`; the stops that follow are ordinary stops. Two
controls. The porter reads the tell, a `Thread.Sleep` in a checkpoint block with the sends
after it and no stop asserted between, keeps those sends out of the stopped scripts, and
emits the knob with the sleep as `after_ms`; the re-port of `nc-breakpointwithoutstop`
has no initial set at all, which is the truth of the upstream test.

**hexdbg binds into a running process by stopping it** (`session.rs`, `synchronised`):
`ICorDebugCode::CreateBreakpoint` and `Activate` need a synchronised process, so a
`setBreakpoints` or `setFunctionBreakpoints` that arrives while the state is `Running`
calls `Stop`, binds, and `Continue`s, on the controller thread and never in a callback.
The runtime counts stops, so a callback that has already stopped the process for an event
this thread has not handled yet keeps its own stop; the pair nets to nothing on top of
it. At a stop nothing changes. Before this the bind failed with a not-synchronised error
and the answer said no code was associated with the line. **All four arms stop twice**,
at `bp` and `bp_func`, the two breakpoints set while the program slept; the only
divergence in the new record is netcoredbg's `line: 0` on the function breakpoint, the
class already recorded.

One consequence for the capture worth knowing: sharpdbg re-announces every pending
breakpoint's "not been processed" message as a `breakpoint` changed event before binding
it, line and function alike, and `breakpoint_messages` would have put that at the first
stop of every scenario with a breakpoint. An event whose message only repeats what a
`setBreakpoints` or `setFunctionBreakpoints` answer already said is therefore not
recorded; the condition failures and hexdbg's just-my-code notice, which say something
new, are.

### Attach (2026-09-04, Windows)

The last surface the `--all` ports are about. `VSCodeTestAttach` starts its debuggee
itself, attaches by pid, sets a breakpoint, and the debuggee sleeps three seconds before
reaching it. A scenario says `"attach": true` and the harness does the same: it starts the
built program with `dotnet`, its output discarded, sends `attach` with the pid where the
`launch` would go, and the rest of the run is a launch's; the `attach` answer is recorded
(`success`, and the message of a refusal), and the process is killed at the end if the
adapter left it alive. Three controls, with the spawn stood in by a fake. The porter sets
the knob for a test that sends `AttachRequest`. Attaching by name, and to a process the
harness did not start, are not knobs: the run has to own the process to be repeatable.

**hexdbg attaches** (`launch.rs`, `attach`; `session.rs`, `attach`): the spike's path, now
in the engine. The runtime's module is polled for in the target (not loaded yet and cannot
look are different answers, hard-won fact 6), dbgshim names the ICorDebug for that exact
runtime, `DebugActiveProcess` takes the process, and from the first callback on the session
is a launch's: `CreateProcess` held until `configurationDone`, every module already loaded
announced through `LoadModule` and binding pending breakpoints, then the process runs.
Two things an attach does not have: a program path, so no PDB is read ahead and a
breakpoint set before the module is announced is answered pending rather than resolved
early; and a first thread that is the main thread, so the "Main Thread" name is not
guessed. A `disconnect` without `terminateDebuggee` on an attached session detaches
(`Stop`, deactivate every breakpoint of ours, `Detach`) and leaves the process running,
which is DAP's default for a session that began with `attach`; the DAP layer knows how
the session began and defaults accordingly. **All four arms stop once at `bp`**; the only
new record is the pending-breakpoint wording, hexdbg now on the same footing as
netcoredbg (unverified until the module arrives). `expected`.

Two hexdbg bugs surfaced on the way, both found because the first live re-run missed the
stop where the first run had it, and a probe that attaches at a chosen delay and prints
every event with its time made them reproducible (a wrong probe first blamed netcoredbg,
whose document matching does not fold a forward-slash path; corrected, both oracles stop
5 of 5 at every delay). First, the just-my-code skip added the same day read the
runtime's per-function status, which on attach answered false for the already-running
`Main` once in three, so the breakpoint was declined as attributed code; it now reads the
attributes from metadata. Second, and the real one: the harness sends `setBreakpoints`
right after `attach`, before the handshake has delivered `CreateProcess`, and hexdbg's
synchronise-around-bind issued a `Stop` and `Continue` on a process still mid-attach.
Every breakpoint bound afterwards was verified and never fired, half the time when
attaching a second in, never when the method had not been compiled yet. With no module
loaded there is nothing to bind against, so nothing to stop for; the request is now
answered pending in that window and `LoadModule` binds it. 8 of 8, then 5 of 5 at each
of three delays. The attach's ICorDebug is also now asked for as version 4.0
(`CreateDebuggingInterfaceFromVersionEx`), as netcoredbg and ClrDebug ask; the older
call pins version 2.0 semantics, and while it was not the cause here, a debugger that
differs from every other client in that setting is a debugger with a class of bugs
nobody else will hit.

With this, **every surface the twelve breakpoint-only ports are about is captured and
implemented**: exception filters, function breakpoints, the thread list, conditions, the
breakpoint script, breakpoints into a running process, attach. What the ports still do
not carry is in the porter's own limits: the one-stop fallback for a breakpoint-only chain
asserting a single hit, and (until later the same day, "Source path resolution" below)
the SrcBreakpointResolve shape (a second source file).

### The platform axis, triaged (2026-09-05, Windows)

The morning's report (132 pairings, 25 with divergences, 594 untriaged, taken on the Mac
with both archives from the same engine source) triaged from the office box with both
archives unzipped side by side. The result is `crossdiff-win-vs-osx-2026-09-05-triaged.txt`:
548 divergences under 25 pairings, 509 `expected`, 14 `gap`, 6 `flaky`, 19 still
untriaged on purpose. The judgements are the first contents of
`scenarios/adjudications/platform/`: ten files, eleven hand-written rules, 85 entries.
In the order it went:

**Two harness defects, both found by the report itself.** `crossdiff --accept` had never
been run for real: `_Accept` lacked the value and pair globs that `report_pair` reads,
and handed `--accept-only` over as a string where `run.py` passes a list, so the first
accept died before recording anything. It takes `run.py`'s whole flag set now and writes
only the judgement files that gained something. The second was in `normalize.py`: the
CRLF fold folds real line breaks, and netcoredbg renders a string value with C# escapes,
so its Windows `StackTrace` carried the four characters `\r\n`, which the path-separator
fold turned into `/r/n` before the line-ending fold ran. sharpdbg renders real line
breaks and folded fine, which is why the morning's twin entry was on the netcoredbg side
of a pair. 48 of the 594 were that spelling, every exception string netcoredbg rendered
in `graphs` and `nc-exceptionbreakpoint`. The fold covers the escaped spelling now, and a
dumped capture is normalised again when it is loaded (`load_capture`, used by
`--from-dump`, `crossdiff` and `stale`), so the next normaliser fix reaches an archive
without a re-capture. This one could not: the old spelling had already lost its
backslashes, so the two Windows scenarios were re-captured (both green live, the two
Windows-only CRLF fingerprints went stale and were pruned, the Mac's twin is the one entry
for both platforms) and `captures-win.zip` re-packed. Controls for both.

**Address noise is rules, and there are seven of them.** `Exception._stackTrace` bytes,
`_ipForWatsonBuckets` (a code address on Windows, always 0 elsewhere), `m_handle` and
`m_cache` under `TargetSite`, `_exceptionMethod` and a record's `EqualityContract`, a
delegate's `_methodPtr`, and `nc-variables`' `DateTime.Now` and `Guid.NewGuid()` results
(the clock, a fresh Guid, and on macOS ICU's U+202F before "AM"). None can repeat between
two processes, so no fingerprint could ever match twice; they carry no `pair`, because
every arm reads a different address on another machine. 444 of the 548, judged by rule.
**That holds on this axis only** (added 2026-12-10). Here each arm is compared with itself
on another machine, so both sides are read the same way, and of 395 pointer rows under these
rules none sets a cut address beside a whole one (win-x64 against linux-x64, 2026-11-13).
Between two arms on one machine it was false: netcoredbg prints `nint`/`nuint` from their
low 32 bits, and the per-process rules there blessed 152 such rows on Windows and 39 on
Linux as addresses that moved. Those rows are entries keyed on width class now, and the six
rules that matched nothing else are deleted ("A rule never judges a pointer-sized row whose
two sides differ in width", under Adjudications).

**Windows-only Watson state** (26 entries, `expected`): at the unhandled stop
`_watsonBuckets` is a `byte[5616]` on Windows and null on macOS, `SerializationWatsonBuckets`
follows it. The runtime fills the field on Windows only; every debugger reads it as it is.

**sharpdbg's decompiled CoreLib lines are the platform, measured** (39 entries win-vs-osx and
21 osx-vs-linux, `expected`, `nc-nojmcasyncstepping`). This paragraph used to say "the patch
axis, most likely": the office box runs `Microsoft.NETCore.App` 10.0.1, the Mac 10.0.11, the
container 10.0.12, and `RunInternal`, `Dispatch`, `WorkerThreadStart` and `StartCallback`
differ by a handful of lines and one column, so a source change between patches was the
natural reading. Checked on 2026-09-14 (Mac) by decompiling the four types from the shipped
CoreLibs with ilspycmd 11.0.0.9375, the `ICSharpCode.Decompiler` version sharpdbg pins, it
does not hold. Linux 10.0.11 against Linux 10.0.12 decompiles all four types identically
(one generator version stamp differs, on the same line), so the patch moved nothing in the
osx-vs-linux class. macOS 10.0.11 against Linux 10.0.11 moves `StartCallback` by 15 lines
and adds a `DispatchItemWithAutoreleasePool` branch before `Dispatch`, and every differing
line is macOS-only CoreLib code: the `FEATURE_OBJCMARSHAL` autorelease pool and the
`TARGET_OSX` block that names the native thread. `ExecutionContext` and `PortableThreadPool`
are identical on every axis, which is why no osx-vs-linux entry names them. Windows is the
same finding with one exception: `ThreadPoolWorkQueue` did change by 81 decompiled lines
between 10.0.1 and 10.0.11 on Windows, before `Dispatch`, so the win-vs-osx `Dispatch`
entries carry both axes; `Thread` and `ExecutionContext` did not change between those
patches on either OS. The landings agree at every step. Value-keyed, and they will *not*
go stale when the boxes are aligned; the notes on the entries say so now. The lesson is
the one `crossdiff.py` already prints: a pairing confounds the two axes, and a story that
fits the numbers is not a measurement. `_meta.json` records the runtimes so the next
report can say this itself.

**netcoredbg drops a pool-thread frame on macOS** (6 entries, `gap`): at `nc-asyncstepping`
steps 34 and 35 it omits `Task.ExecuteWithThreadLocal()`, 10 frames against 11 on Windows.
hexdbg and sharpdbg list the frame on both platforms, so it is on the managed stack there.
The control predicted under "hexdbg on macOS/arm64", showing up as predicted. The arm-vs-arm
files call the bottom of a pool thread's stack composition; here the same debugger answers
differently by platform with no design decision in between, so `gap` on netcoredbg-on-macOS.

**sharpdbg's thread list is platform-dependent** (8 entries in `threads` and `nc-threads`,
`gap`): on Windows it lists one thread more, a runtime thread with no managed frames and no
`CreateThread` callback, shown as "<No Name>". That thread holds managed id 1 there, and
sharpdbg names "Main Thread" by managed id 1, so the thread running `Main` is "<No Name>"
on Windows and "Main Thread" on macOS in `threads.json` (in `nc-threads`, where the program
creates no `Thread`, it is "<No Name>" on both). netcoredbg and hexdbg list the same threads
with the same names on both platforms. The drafted upstream report ("The thread list")
gains a platform line.

**sharpdbg's step-over across an async void continuation is a race, not a platform
difference** (6 entries, `flaky`): step 43 of `nc-asyncstepping`, a `stepOver` inside the
async void lambda at `test_async_void2`, either completes as a step on `Main` line 73 with
the chain's last step running to the `test_async_void3` breakpoint, or runs straight into
that breakpoint with the last step finding the program exited. The archives held one shape
per platform; a second Windows run produced the macOS shape on Windows. Both shapes
recorded, neither blessed.

**Still open, 19 entries: sharpdbg's first `stepIn` in `nc-nojmcasyncstepping`.** Step 1
enters the `[DebuggerStepThrough]` async method (sharpdbg has no attribute filtering) and
lands in `Object..ctor()` on Windows, in `AsyncTaskMethodBuilder.Create()` on macOS, with
the frames under it shifted; the second Windows run landed identically, so Windows is
stable and the plausible cause is JIT inlining that differs by architecture or patch. The
record said a second run on each side before judging; the Mac's is the one missing
(`NEXT.md`, "Resuming on the Mac"). One harness fix came out of reading it: a marker was
attributed by line number alone, so the Mac's landing at `AsyncTaskMethodBuilder.cs:31`
read as a landing on `test_attr_func2`, whose line is 31 of `Program.cs`. A marker now
names a line of the scenario's own source file; a frame with no source name still matches
by line (an adapter that gives none gives line 0 with it). The archived Mac capture keeps
the old label until it is re-dumped. Three controls.

**Not done here: the stale prune.** `stale-three-platforms-2026-09-05.txt` lists 109 over
three archives, and the Linux one is on the Mac; pruning from two would delete every
`PLATFORM linux-arm64` entry as stale. The pair alone still says 584.

### Source path resolution: the two-file test, ported (2026-09-05, Windows)

`VSCodeTestSrcBreakpointResolve` was the one DAP test the porter refused. It keeps a
second `Program.cs` under `folder/` on purpose, a trap for a debugger that matches
documents by file name, and sets its breakpoints under a dozen spellings of the first
file's path. What it is about is a surface the harness did not have: **which document a
`setBreakpoints` binds to** when the client's path is relative, dotted, differently cased
or names no file at all, and where on the line it binds when the line has no code, sits
inside a lambda, or carries two local functions.

The knobs. A breakpoint entry may carry `path`, a spelling sent **verbatim** as the
request's `source.path` (`name` is its base name): `../Program.cs`,
`VSCodeTestSrcBreakpointResolve/Program.cs`, `./VSCodeTestSrcBreakpointResolve/folder/../Program.cs`,
`../wrong_folder/./Program.cs`, and, as a per-platform dict, `PROGRAM.CS` on Windows
against `Program.cs` elsewhere. Entries are grouped by spelling into one `setBreakpoints`
per document, the scenario's own file first, and the record keeps the shape one document
always had, each spelled answer carrying the `path` it was asked under and the `source`
the adapter says it bound to, relative to the project when it lies under it. Verbatim,
not joined to anything: the first attempt joined a spelling to the project's parent, and
netcoredbg refuses an absolute path it does not know outright, applying its relative rule
to relative spellings only, which is what upstream sends. A frame's `source` is
project-relative too now, so `folder/Program.cs` is not `Program.cs`; the normaliser
folds only absolute and here-relative paths, and leaves `path` fields alone. The porter
carries every `.cs` beside the test at its relative path, folds an `if (isWindows) ...
else ...` pair of breakpoint calls into one dict-path entry, and turns
`AddManualBreakpoint("Program.cs", N)`, a breakpoint by literal upstream line number that
stripping the checkpoints would move, into a `manual_N` marker on that line before the
strip. The port is 4 initial breakpoints, 9 re-sends and 47 markers, run to exit; the
four existing breakpoint-script ports re-port byte-identical; ten controls.

**netcoredbg's chain is the upstream test's, 33 stops.** Every spelling resolved to
`Program.cs` (its rule: fold `.` and `..`, a bare name takes the shortest same-named
document, a longer tail the shortest path ending with it), the wrong-folder spellings
unbound, `PROGRAM.CS` bound on Windows, one stop per line however many spellings bound
it, a blank line inside a delegate moved to the delegate's next statement, a field
initialiser stopping in both constructors. The runtime axis: zero.

**sharpdbg binds into the wrong file, and stops once per breakpoint id** (`gap`, for the
upstream report). Every breakpoint it was asked for, under the absolute path of the right
file as much as under a spelling, bound into `folder/Program.cs` at its one statement: a
raw probe with the right file's line 47 by absolute path and `../Program.cs` line 56
stopped at `folder/Program.cs:379` both times. It matches documents by file name and
takes the first, so the chain never starts: four stops at the trap line, one per
breakpoint id bound there, where netcoredbg stops once for a location however many
breakpoints resolve to it. 8 divergences; the other seven are the pending-message rule
and the spelling echoed as the source of an unverified answer.

**hexdbg needed two engine changes, and then walked the 33 stops landing for landing.**
First, `ppdb::resolve_document`: netcoredbg's spelling rule, behind `find_document` so
every bind path uses it (at request time, from the program's PDB before its module loads,
on module load), with one departure, a tail matches at a directory boundary; the
breakpoint answer names the document it bound to. Second, the engine finding of the
day: **`resolve_line` bound a line into every method that had code on it.** A statement
and the lambda or local function starting on the same line bound in both and stopped
twice; `void a() { }; void b() { };` stopped in `Main`'s empty statement and then in `a`;
a blank line inside a delegate bound to the enclosing `ForEach` call instead of the
delegate's next statement: 41 stops against 33. It follows netcoredbg's rule now
(`GetMethodTokensByLineNumber` and the managed `ResolveBreakPoints`): one method per
line, the innermost whose range holds the line, else the one starting on it, else the
first below; inside it the point ending soonest at or after the line; a nested method
starting on or right below the line wins when its first point ends before the enclosing
method's does, unless its whole body lies inside that point, a lambda passed as an
argument, which binds to the call; a span that appears in several methods, the
constructors' field initialiser, binds in all of them. 89 divergences in five classes,
all known ones: the frame-naming rule, hexdbg's early-verified answers (now naming the
document), the unverified answer's absent line, the wording for a document nobody has,
and the Phase 1 tree of a `List<string>` (`gap`) with its array paging hint. `cargo
test` 28, the new one the spelling rule over the test's own two documents.

Left open: the porter's one-stop fallback, unchanged; a re-send that empties a spelled
document's list is not sent, since an emptied document has no entry left to carry its
spelling; and the Mac has no capture of this scenario until its next dump.

### Phase 2 begins: `$exception` (2026-09-05, Windows)

The first Phase 2 item, chosen because every exception scenario already carried the
judgement it would be scored against: 56 `gap` entries saying netcoredbg lists a
`$exception` pseudo-variable first in `Locals` at an exception stop and inside a `catch`,
and hexdbg does not. It does now: the thread's `ICorDebugThread::GetCurrentException`,
which the runtime keeps set from the throw through the handler, presented as a variable
named `$exception` with the exception's type, ahead of the frame's own locals, in every
frame of the stopping thread (netcoredbg asks the thread for every frame's scope; a frame
walked on another thread gets none here). Its children are the object's instance fields,
Phase 1's expansion, so its subtree diverges from netcoredbg's exactly the way `error` and
`e1` beside it already did.

All 56 entries went stale on the first run and were pruned; the four scenarios (`graphs`,
`nc-exceptionbreakpoint`, `nc-nojmcexceptionbreakpoint`, `nc-unhandledexception`) are
green live, 63, 53 and 1 stops on hexdbg as on netcoredbg. What replaced them, 828
divergences on the hexdbg pairing, is mostly unmasking: while hexdbg's `Locals` lacked
`$exception` the differ stopped at the list and never compared the members of the
exception locals beside it, so the Phase 1 fields-only class (`Message`, `Source`,
`Data`, `TargetSite` and the other properties, the `Static members` node netcoredbg gives
even a null `_innerException`), the `nint`/`IntPtr` naming class and the array
paging-hint class all appeared under `$exception`, `e1`, `e2` and `error` at once, each
recorded under its existing wording. One class is new, and is a finding on netcoredbg:
**its property func-evals mutate the exception it is showing.** Reading `Source`, `Data`
and `TargetSite` runs their getters, which lazily fill the backing fields `_source`,
`_data` and `_exceptionMethod`, so netcoredbg's *field* list shows an assembly name, a
`ListDictionaryInternal` and a `RuntimeMethodInfo` the program never computed, where
hexdbg reads the fields as they are: null, typed as declared. A debugger changing the
debuggee's state while inspecting it is the worse side; `gap` on netcoredbg, 309 entries
across the three scenarios. A `_ipForWatsonBuckets` address rule now exists for the hexdbg
pairing in the two ported files, whose rules are pair-scoped.

**Stronger evidence for the same finding, 2026-09-13, from M2b.** Two things this pass could
not see. **The mutation accumulates across stops**: in `graphs` netcoredbg's own tree shows
`_source` null *and* `Source` computed, because the field row serialises before the property
row that writes it, but in `nc-exceptionbreakpoint`, where the suite stops repeatedly on the
same exception object, `_source` already holds the written value when the field is captured
-- the write from an earlier stop is still there, so the object stays changed for everything
that looks at it afterwards. And **`Data` does not merely read, it allocates**: its getter
news up a `ListDictionaryInternal` when `_data` is null, and expanding that row in
netcoredbg's tree shows the `head`/`version`/`count` of an object that did not exist until
the debugger asked. hexdbg now lists the same eleven property rows and answers six of them
by interpreting the IL -- agreeing with netcoredbg on every one -- while refusing the five
that would allocate or call native code, so the two arms can be compared row for row rather
than present-versus-absent.

Not done: `$exception` in `evaluate` (netcoredbg's evaluator accepts the name; hexdbg's
Phase 1 evaluator does not know it yet), and everything else on the Phase 2 list:
`DebuggerDisplay`, collection views, `Static members`, `$returnValue`.

### `DebuggerDisplay` (2026-09-05, Windows)

The second Phase 2 item and ROADMAP §4C's first choice: `[DebuggerDisplay("{Amount}
{Currency,nq}")]` rendering `12.5 USD` where an engine that ignores it renders
`{Ns.Money}`. `corpus/Shapes` has carried one such type since §6.2 and answered only
whether an arm honours the attribute at all; the question this time was *how*, so the
surface got a corpus program and a scenario of its own, `corpus/Display` and
`scenarios/display.json`, one local per shape. **sharpdbg is the only arm that honours it,
so it is the reference the rules were measured against and netcoredbg is the control**,
rendering `{Ns.Type}` for all seventeen locals.

Measured first, implemented second. What the reference does, and where hexdbg follows it:

| Shape | netcoredbg | sharpdbg | hexdbg |
|---|---|---|---|
| `{Amount} {Currency,nq}` | `{Display.Money}` | `12.5 USD` | `12.5 USD` |
| `{Amount} {Currency}`, no `nq` | `{Display.QuotedMoney}` | `12.5 USD` | `12.5 "USD"` |
| `{_name,nq} -> {Next._name,nq}` | `{Display.Link}` | `head -> tail` | `head -> tail` |
| the same, with `Next` null | `{Display.Link}` | `error: CIL execution failed …NullReferenceException` | `tail -> <error: Object reference not set…>` |
| `\{{Value}\}` | `{Display.Braced}` | `error: A '{' character may only be escaped by doubling` | `{3}` |
| `{NoSuchMember}` | `{Display.Missing}` | `error: The name 'NoSuchMember' does not exist…` | `<error: …does not contain a field named 'NoSuchMember'…>` |
| `""` | `{Display.Empty}` | `` (empty) | `` (empty) |
| `{Sum}`, a computed property | `{Display.Summed}` | `42` | `{Display.Summed}` |
| `{Describe()}`, a method | `{Display.Called}` | `called 5` | `{Display.Called}` |
| inherited from a base | `{Display.Derived}` | `{Display.Derived}` | `base b` |
| `Name =`, `Type =` | `{Display.Labelled}` | `renamed = 11` | `11`, typed `RetypedThing` |
| `box of {Value}`, `Value` a `Money` | `{Display.Box<…>}` | `box of Display.Money` | `box of 1 EUR` |
| `cycle {Other}`, pointing at itself | `{Display.Cycle}` | `cycle Display.Cycle` | `cycle {Display.Cycle}` |
| `List<Money>`, CoreLib's `Count = {Count}` | `{System…List<…>}` | `Count = 1` | `{System…List<…>}` |

**Five sharpdbg defects came out of that table, all of them REVERSE DIRECTION — the
reference implementation is worse than the arm being built against it.** (1) A string
fragment is never quoted, which makes `,nq` — a specifier whose entire meaning is *no
quotes* — a no-op, and makes a quoted string impossible to ask for. (2) `\{` and `\}`, the
documented escape for a literal brace, are not implemented: sharpdbg compiles the display
string as a C# interpolated string and fails the whole value on the backslash. (3) A
fragment that names nothing replaces the *whole* value with the error rather than its own
place in it, so `Name={Name} Bad={Nope}` loses the half that worked. (4) A null anywhere on
a fragment's member path does the same, through a `NullReferenceException` out of its IL
interpreter — an ordinary shape for a linked structure, and the head of the very same list
renders fine. (5) `Name =` is folded into the *value* (`renamed = 11`) and `Type =` is
dropped, where both name columns, not the value. A sixth is invisible to the differ
because it makes the two oracles agree by accident: **sharpdbg does not honour attribute
inheritance**, though `DebuggerDisplayAttribute` is `Inherited = true`, so a derived type
that declares none of its own gets `{Ns.Derived}` from both arms. Recorded in the hexdbg
pairing's note for that local, which is the only place the harness can see it.

**hexdbg's own rules, each of them a decision the measurement forced** (engine
`display.rs`, five unit tests, and the entry per shape in
`scenarios/adjudications/display.json`):

* A fragment's value is rendered the way the debugger renders any value, so a string is
  quoted and `,nq` is what removes the quotes. Any other trailing all-letters specifier
  (`h`, `d`, `ac`) is dropped and the value rendered, rather than the display failing; the
  comma in `grid[1, 2]` is not a specifier.
* `\{`, `\}` and `\` are literals. An unterminated `{` is literal text.
* The attribute is looked up on the type and then on each base, so inheritance works.
* Displays compose: a fragment holding an object is rendered by *that* object's display,
  which is most of what makes the attribute worth having on a tree. It terminates because
  a type already being rendered further up the stack is not re-entered — that is what
  turns `cycle {Other}` on a self-reference into `cycle {Display.Cycle}` instead of a
  recursion — with a depth cap of four behind it for a long chain of distinct types.
* `Type =` names the type column. **`Name =` is read past and deliberately not applied**:
  a local's name is the name the source gave it and the name a client sends back in
  `setVariable`, and renaming it from an attribute on the value's type would break that
  round trip for a presentation nicety.

**The rule that matters most is what happens when a fragment cannot be evaluated**, and it
splits by *whose* fault the failure is. A fragment that fails for a reason about the
program — no member of that name, a null on the path — puts `<error: …>` in that
fragment's place and the rest of the display still renders, because that is information. A
fragment the engine cannot evaluate *yet* — a property with a body, a method call, both
Phase 3's func-eval — abandons the whole display and falls back to `{Ns.Type}`. Without
that second half the feature would be a regression: `List<T>`'s own CoreLib display is
`Count = {Count}`, `Count` is a property, and every list in every scope would have read
`<error: …properties and methods are not evaluated in Phase 1>` instead of its type. The
two are told apart by asking the type whether it has a property or method of that name
after the field lookup misses, which is the same distinction the Phase 1 evaluator already
draws between "that is Phase 3" and "no such name". Those locals therefore *agree* with
netcoredbg today and re-open when func-eval lands.

90 divergences under the new scenario, all adjudicated: 54 on the sharpdbg pairing (4
`expected`, 50 `gap`), 36 on hexdbg's (7 `expected`, 29 `gap`). Nearly every `gap` is on
netcoredbg, which honours none of the three presentation attributes; the five above are on
sharpdbg. Elsewhere in the suite the change moved exactly two values, both in `shapes`,
both `Shapes.Money` — the type §6.2 put there for this. Nothing in `collections` or
`basics` moved, which is the fallback rule doing its job.

Still open on this surface: `DebuggerTypeProxy` and `DebuggerBrowsable`, the other two
attributes of §4C, and every fragment that needs a call.

### `DebuggerBrowsable` and `DebuggerTypeProxy` (2026-09-05, Windows)

§4C's other two attributes, and the ones that decide *which children a value has* rather
than what its summary says. `corpus/Shapes` has carried a `Bag` with both since §6.2 and
only ever asked whether an arm honours them; `corpus/ported/VSCodeTestVariables` has a
struct with `RootHidden` and `Never` on properties that no scenario inspects. So, as with
`DebuggerDisplay`, the surface got a program and scenario of its own — `corpus/Members`,
`scenarios/members.json` — measured against both oracles before any engine code was
written.

**They are not the same kind of work, and only one of them is Phase 2.** `Browsable` is
metadata plus presentation. A **`TypeProxy`'s members are computed by user code**: honouring
it means constructing the proxy in the debuggee (`new CountedProxy(counted)`) and reading
it, which is a func-eval and therefore Phase 3. hexdbg implements the first and records the
second as a gap with the measurement behind it.

| Shape | netcoredbg | sharpdbg | hexdbg |
|---|---|---|---|
| `Never` on a field | shown | hidden | hidden |
| `Never` on a static | shown | hidden | hidden |
| `Never` on a base class's field | shown | hidden | hidden |
| `Never` on a **property** | **hidden** | hidden | n/a (lists no properties) |
| `Collapsed` | shown | shown | shown |
| `RootHidden` over an array | `Items` | `[0] [1] [2]` | `[0] [1] [2]` |
| `RootHidden` over an object | `Part` | **`Part`** | `A B` |
| `RootHidden` over an int, over null | shown | shown | shown |
| auto-property backing field | `Value` | `Value` | `Value` |
| primary-constructor capture `<seed>P` | hidden | hidden | hidden |
| `TypeProxy`, property proxy | `Raw` | `Count`, `First`, `Raw View` | `Raw` |
| `TypeProxy`, field proxy | `Real` | `Doubled`, `Raw View` | `Real` |
| `TypeProxy`, ctor throws | `X` | **the exception's 26 members** | `X` |
| `TypeProxy` on `Lazy<int>` | 7 raw members | `IsValueCreated`, `Value`, `Mode`, … | 3 raw members |
| `Never` on a proxy's own member | n/a | hidden | n/a |

**The finding that refines a recorded baseline: netcoredbg honours `DebuggerBrowsable` on
a property and not on a field.** `Props` lists `ShownStored` alone on every arm — the two
`Never` properties are hidden — while `Fields.Hidden`, `BaseWithHidden.BaseHidden` and
`Statics.HiddenStatic` are all shown. The baseline recorded on 2026-08-30, "netcoredbg
honours none of the three", was measured on `Bag.Hidden`, which is a field, and is true
only of fields. The property half never diverges, so the differ cannot see it; it is here
because the corpus was built to ask.

**Two more sharpdbg defects**, on top of the six the `DebuggerDisplay` scenario found.
(1) `RootHidden` lifts an array and **not an object**: `LiftedObject` shows `Part` under
sharpdbg exactly as under netcoredbg, so the two oracles agree by accident and only the
hexdbg pairing shows it. (2) **When a proxy's constructor throws, sharpdbg shows the thrown
exception's members as the value's children** — `_message`, `_stackTrace`, `TargetSite`
and the rest of `System.Exception`, twenty-six of them, with the real member tucked under
`Raw View`. A user expanding `angry` sees what looks like an exception object rather than
an `Angry`, and nothing says the presentation failed. Also visible on `Lazy<int>`: its
CoreLib display renders as `ThreadSafetyMode = , IsValueCreated = True, …` — the `Mode`
fragment comes out empty, and the booleans come out as .NET's `True` where the same value
as a variable renders `true`, so sharpdbg's fragment rendering is not its own value
rendering.

#### The auto-property trap, and its second half

**The C# compiler emits `[DebuggerBrowsable(Never)]` on the backing field of every
auto-property.** It means "do not show the raw field beside the property". An engine that
lists fields and hides `Never` ones without knowing that deletes every auto-property from
its own output — `Money.Amount`, `Person.First`, every positional record member, most of
the ported corpus. `Auto` is the control that catches it, and hexdbg's rule is: for a
compiler-generated `<X>k__BackingField`, which it already presents *as* the property `X`,
read the attribute the author put **on the property** and ignore the compiler's on the
field. That is both halves — `Auto.Value` stays, and a `Never` the author wrote on an
auto-property is honoured, which is why `Props` agrees with both oracles.

The second half has no property to fall back to. **A primary constructor captures its
parameter in a compiler-generated `<seed>P` field that the compiler also marks `Never`**,
and there is nothing to show in its place. `Captured` settles it by measurement rather
than argument: **all three arms hide it**, and the two oracles surface the captured value
through the `Doubled` property instead. hexdbg hides it and, listing no properties, shows
`Plain` alone — the missing member is the recorded Phase 1 properties gap, not a new one.
`corpus/Stepping`'s `Box` is the same shape and is why its `namedVariables` moved.

#### What hexdbg does

`engine/src/browsable.rs`, three unit tests. `Never` skips the member in the instance
list, in a base class's contribution and under the `Static members` node, and the
`namedVariables` count is computed by the same walk so the hint matches what a client gets
back. `RootHidden` drops the member and splices in its children — an array's elements or
an object's fields, where sharpdbg does only the first — and a member with nothing to give
(a primitive, a null) is shown as itself, which is the only answer that does not lose the
value. A lifted child's `Source` still runs through the hidden member, so a re-read after
a `setVariable` follows the path the value was actually reached by, and a chain of
`RootHidden` members stops at four deep because such a chain is legal and can cycle.

One cost is recorded rather than hidden: `Shapes.Bag`'s only field is its `Never` one, so
hexdbg now reports `Bag` as a leaf with nothing to expand. Honouring the attribute is
right, but hexdbg has no `Raw View` node to reach a hidden member through — the same Phase
2 work as collection views and the proxy itself.

53 divergences under the new scenario, all adjudicated: 31 on the sharpdbg pairing (2
`expected`, 29 `gap`), 22 on hexdbg's (4 `expected`, 18 `gap`). Elsewhere the change moved
two paths in `shapes` and six in `stepping`, both recorded above.

Still open on §4C: `DebuggerTypeProxy` (Phase 3, it needs the func-eval), a `Raw View`
node, and collection views.

### The platform axis, the Mac's half (2026-09-09, Mac)

The 2026-09-05 triage left three things for this machine ("Resuming on the Mac"): the
one class it could not judge without a second run here, the stale prune the Windows box
could not do without the Linux archive, and the three scenarios only `captures-win` held.
The re-packed Windows zip of 2026-09-05 10:00 has not been carried over yet, so the
Windows archive on this box is still the Sep 4 one; everything below that needed it is
said so, and nothing was pruned or judged that the fresh zip could contradict.

**The Mac archive was behind the engine, and the stale report said so first.** The Sep 5
morning re-dump was taken from the Sep 4 source, before `$exception`, `DebuggerDisplay`
and `DebuggerBrowsable` landed, so the first three-archive stale report of the day
listed 888 entries, not 109: every hexdbg-pairing entry Windows recorded on Sep 5 for
a value those three moved (`graphs` 24, `shapes` 4, `stepping` 6, `nc-exceptionbreakpoint`
427, `nc-nojmcexceptionbreakpoint` 316) matched nothing here, current on Windows and
invisible from this box. A stale report over archives of two ages says "stale" for
"newer than my archive", which is the reading to be careful of. hexdbg rebuilt from the
Sep 5 source (`cargo test` 37), the whole suite re-dumped, 36 scenarios and four arms:
35 green and one untriaged, below. After that the report was the Sep 5 list again plus
`nc-nojmcexceptionbreakpoint`'s 316 and two in `threads`. The 316 went to zero once the
Linux archive was refreshed (below): they are `$exception` children lists this Mac does
not produce but Linux and Windows do, so a two-platform view had them wrong, as the tool's
own help warns. The two `threads` entries were recorded on Windows on Sep 5 from a shape
the Sep 4 archive does not hold and wait for the zip. `captures-osx-arm64.zip` re-packed
from the fresh archive.

**sharpdbg's first `stepIn` in `nc-nojmcasyncstepping` is stable on both sides** (the 19
entries left open on Sep 5, now `expected` under the platform pairing). Two more runs
here, dumped to scratch and compared by hand with the archive: all three land in
`AsyncTaskMethodBuilder.Create()` at `AsyncTaskMethodBuilder.cs:31` with six frames,
against `Object..ctor()` at `Object.cs:49` with seven on Windows, twice. The landing is
inside the same `[DebuggerStepThrough]` method either way, one JIT frame apart, so this is
inlining or prolog shape that differs by architecture or CoreLib patch, not a different
stop; value-keyed, a patch bump on either box re-opens it. As predicted, the fresh Mac
capture no longer labels that step `test_attr_func2`, and the marker path stopped
diverging with it (57 judged of 57).

**The thread-count race, under two more pairings** (`flaky`). The re-dump caught
netcoredbg/net10.0 on the four-thread side of `threads.json`'s known race at
`both_waiting` (a second unnamed managed thread alive, the sorted names shifted) while
sharpdbg and hexdbg listed three, a combination the arm-vs-arm file had never held, so
the sharpdbg pairing was the suite's one untriaged item. Recorded `flaky` with the
existing note, and, because the Windows archive holds the three-thread shape, under the
netcoredbg/net10.0 platform pairing too, `flaky` rather than `expected` as the Sep 5
async-void step-over was: neither shape blessed. A live re-run of `threads.json` the same
hour put netcoredbg/net10.0 on four again, so it has been on the losing side three of
four times on this box today, with Docker Desktop's VM up beside it; still recorded as
the race the note describes, not re-judged, and worth a look if it keeps that ratio
without the load.

**The stale prune, 108 entries over three archives.** `stale` with `--only`, scenario by
scenario, for exactly the seven the Sep 5 report listed and whose counts the fresh report
reproduced: `stepping` 80 (the 72 `(path gone)` runtime-axis entries from before frame
keys gained the `Module.dll!` prefix, now judged by the two `flaky` rules and 30 entries;
the 8 async-composition entries under sharpdbg), `basics` 6, `collections` 4,
`asynciter` 2, `generics` 1, `nc-evaluate` 11, `nc-asynclambdaevaluate` 4, all of them
hexdbg Phase 1 values Phase 2 replaced. Checked by re-diffing each of the seven from
every archive (`--from-dump`, 21 runs, all green; the per-archive stale counts that remain
are the other platforms' entries, as designed) and a live run of `stepping`. Not pruned:
`threads` and `nc-nojmcexceptionbreakpoint`, above, and the rules the report lists as
unmatched, which are for their author.

**`DIFFTEST_DAP_LOG=DIR`** writes every arm's raw DAP exchange to `DIR`, one JSON line per
message, one file per arm and scenario, natively and through `ci_local.py --docker`
(which mounts the directory into the container). The capture's `log_tail` was the only
transcript the harness kept, and the Linux report below needed the whole of it; the
2026-09-03 race was read from an ad-hoc one. Un-normalised on purpose: it is evidence,
not something the differ sees.

**The linux-arm64 row diffed against an unpinned sharpdbg until 2026-09-15.** The
container clones the repo fresh and runs `get_sharpdbg.py` every time, and that script
cloned upstream HEAD at depth 1; the only pin was `refs/sharpdbg-version.txt`, gitignored
and per machine, which the boxes kept and the container never had. Nothing landed upstream
between the pin (`293d77f`, 2026-09-02) and 2026-09-14, so every earlier container archive
was at the pin by luck. On 2026-09-14 nine commits landed — "fix async stepping", "better
tuple variable display" — and the next container run came back with 280 untriaged rows in
four scenarios on the sharpdbg pairing: step chains leaving netcoredbg's markers, a tuple
rendered `(1, "one", (2,3))` where every archive has `(1, one, (2,3))`. netcoredbg's chains
were identical to the previous run step for step, which is what said the debuggee had not
moved. That archive was set aside and nothing was recorded from it: a judgement against a
build no other archive has seen is attributable to nothing. `tools/get_sharpdbg.py` now
carries a committed `PIN`, as `get_netcoredbg.py` carries `BASELINE`, checks it out by a
shallow fetch by hash, moves a drifted checkout back on a plain run, and moves forward only
under `--update`, which says to bump `PIN`. The pinned re-run was 36 of 37 green with one
new row, sharpdbg's synthetic async-caller frame absent at one `asynciter` stop (7 frames
against 8 on every other archive), recorded `flaky` with its 8-frame sibling flipped from
`expected` to `flaky` so neither shape prunes the other.

**The linux-arm64 row, refreshed, and sharpdbg's stack-less stops did not come back.**
`ci_local.py --docker` with the transcript switch on: image rebuilt from scratch (the SDK
base image had to be pulled again, slowly), oracles fetched and hexdbg built from a bare
clone, controls, then all 36 scenarios with four arms, 35 green from the container and one
untriaged, judged from the dump: at the two `stepping` stops after `await DelayedAsync`,
netcoredbg's .NET 9 arm showed the continuation dispatched to the pool (5 frames, a fresh
stack from `RunFromThreadPoolDispatchLoop`) where its .NET 10 arm, sharpdbg and hexdbg all
ran it inline on the thread that completed `DelayedAsync` (13, `TrySetResult` and
`RunContinuations` above the user's frame); the Sep 2 container run had every arm inline.
Debuggee scheduling, not a debugger's answer, and the class the two `flaky` rules over
CoreLib frame names already describe, so the six counts are `flaky` entries under the
runtime pairing. Under the sharpdbg pairing the same six paths are one frame apart for a
different reason: sharpdbg renders a `[Native to Managed Transition]` entry at the bottom
of the pool thread's stack on Linux, which the other two do not render as a frame,
recorded `gap` with the rest of the composition class. Then the finding this run was for:
**sharpdbg produced no stack-less `stopped` event anywhere** — `nc-stepping` 100 steps
with every `stackTrace` answered (the transcript has 100 `stopped` events and zero empty
responses), `stepping` and `nc-evaluate` both `stops_without_stack: 0` — against 92 of
131 in `nc-stepping` and the capture giving up in the other two on 2026-09-02. Same pin
(`293d77f`, the 0.1.17 build), same image recipe, same host; what differed is that the
Sep 2 run was under host load. The upstream report is therefore not filed: its evidence
is one run that a second, logged run does not reproduce, and a maintainer would be right
to ask for the transcript, which now exists for the next occurrence and not for that one.
The 270 entries that class had (`nc-stepping` 261, `stepping` 7, `nc-evaluate` 2) were the
only ones left stale over three fresh-enough archives and are pruned, so a recurrence
turns the row red instead of matching a note quietly; `captures-linux-arm64-2026-09-02.zip`
keeps the run that saw it, and the fresh archive is packed under the usual name. Worth
noting, also the same as Sep 2: netcoredbg listed `ThreadPoolWorkQueue.Dispatch()` on
linux-arm64 with .NET 10 this time, where the Sep 2 run had it omitted, so that walker
difference is not stable either.

The three scenarios only the Windows archive held (`nc-srcbreakpointresolve`, `display`,
`members`) ran here into the archive, four arms each, green with nothing new; `display`
and `members` carry no platform-shaped value and the platform report agrees. Controls
160.

### The `Raw View` that was not the fix, and `SortedList<K,V>` (2026-09-10, Windows)

Two Phase 2 items from the "next" list, one of which turned out not to exist.

**An object-level `Raw View` would not have given `Shapes.Bag` its children, and the note
that said it would was wrong.** The 2026-09-06 write-up below left `Bag` — a `Never`-hidden
field, a `Count` property, a `[DebuggerTypeProxy]` — as a leaf on hexdbg "with nothing to
reach the hidden member through", and sharpdbg's `Raw View` as the model for reaching it.
Measured before any code was written, sharpdbg's `Raw View` does no such thing:

| | sharpdbg | hexdbg |
|---|---|---|
| `bag` (`Hidden` is `Never`) | `Total` (proxy), `Raw View` → `Count` | nothing |
| `mixed` (`Real` is `Never`) | `Sum` (proxy), `Raw View` → `Also` | `Also` |

`Hidden` and `Real` appear nowhere on sharpdbg, `Raw View` included: it honours `Never`
exactly as its expansion does, and every variable that has a `Raw View` there (`counted`,
`fielded`, `mixed`, `lazy`, `bag`) has a proxy. **`Raw View` is the escape from a
`[DebuggerTypeProxy]`**, not from `Never`. So `Bag` is a leaf on hexdbg for two Phase 3
reasons — `Count` is a property, `Total` needs the proxy constructed — and for no Phase 2
one. A `Raw View` that revealed `Hidden` would have diverged from the reference arm on the
one row where it and hexdbg agree; one that honoured `Never` would have shown, for hexdbg
today, exactly what the expansion already shows. The item is struck from the list and the
two `shapes` entries re-noted, verdicts unchanged: a gap on netcoredbg for ignoring the
attribute, a gap on hexdbg for the property and the proxy, re-opening when either lands.
How it was caught is the part worth keeping: the item's backlog had been counted as 147
entries, and 145 of those were the collection-view class, where netcoredbg is the gap.
**Count the class before building the feature.**

**`SortedList<K,V>`**, the array-backed layout the table lacked. `corpus/Views` gains an
eighteenth local, declared last so the seventeen before it keep their indices, built out
of order and with one entry removed. netcoredbg's raw expansion gave the fields — `keys`,
`values`, `_size`: the arrays without the underscore the count has — and the removal gave
the trap the local exists for. After `Remove("b")`, `keys` reads `[a, c, null, null]` but
`values` reads `[1, 3, 3, 0]`: a removal shifts both arrays down and clears only the
reference-typed one, so past `_size` a real-looking `3` sits against a null key.
`Layout::Parallel` reads the first `_size` pairs and nothing past them
(`collections::parallel_index`, with the test that says why), presents them as the
dictionary does — `["a"] = 1`, `["c"] = 3`, named by key when the key renders as a scalar,
`Count = 2`, `Raw View` beneath, `namedVariables 1` and `indexedVariables 2` — and refuses
`s[0]`, whose indexer is `this[TKey]` over a layout that happens to be positional
underneath, the most plausible wrong answer in the table. sharpdbg views it as
`[0] = [a] = 1`, its recorded `Name =` folding. Nine divergences under the new local, every
one a class `dict` already carries, recorded under the same notes; and the marker's line
moved, so the `breakpoints[0].line` entry (hexdbg answers the statement's first line,
netcoredbg echoes the requested one) was re-keyed from 112/107 to 124/118 and its old
entry pruned. The full run then found the layout already sitting in a ported corpus:
`nc-evalarraysindexers` has an `slist`, a `SortedList<string, int>` of five, and hexdbg
now views it (`Count = 5`, five keyed children, `Raw View`), three more divergences under
the same note. The same run had netcoredbg's net9.0 arm hang on `asynciter`'s evaluates
(`no response within 30.0s`, on the netcoredbg-vs-netcoredbg pairing, hexdbg not
involved), which the record already names as what a batch of eight provokes; solo it was
green with an empty error list, and that is the capture in the archive. `cargo test` 47.

**Where the backlog actually is, counted.** 4,232 `gap` entries sit on a hexdbg pairing,
in 67 classes. One class holds 2,517 — the Phase 1 evaluator refusing method calls,
properties, indexers and generic type names — and another ~1,305 mention a func-eval.
Every remaining Phase 2 item is small next to that: hex and decimal formatting,
`$returnValue` and `$exception` in `evaluate` have no recorded gaps at all yet, because no
corpus asks; the `Static members` node touches ~331 entries, but nearly all of them are
also property gaps at the same paths, so the node would re-open them for re-triage rather
than close them. And a large share of the 4,232 are gaps on **netcoredbg**, not on hexdbg —
309 for its property func-evals mutating the exception they display, 280 for empty refusal
messages, ~185 for `error: 0xADDR` as the whole diagnostic, 52 for reporting a throwing
expression as a successful evaluation — and not one has been filed upstream, against nine
for sharpdbg. Both conclusions are in NEXT.md: Phase 3 is the lever, and netcoredbg gets
the treatment sharpdbg got.

## Collection views, and the `Raw View` node

§4C's "collection & dictionary summaries": the presentation that makes a `List<T>` read as
its elements instead of as `_items` / `_size` / `_version`, with the fields still reachable
under a `Raw View` child. `corpus/Views` and `scenarios/views.json`, seventeen locals, one
per question the shape of a view has to answer.

**The baseline, measured first as usual.** netcoredbg has no view at all: every container
expands raw, plus the properties and explicit interface members it func-evals — thirteen
children for a `List<T>`, twenty-eight for a `Dictionary<K,V>`. **sharpdbg views
everything**, including the tree- and node-backed types, and gets every hard case right:
the hole a removal leaves is skipped, a wrapped `Queue<T>` reads from its head, a
`Stack<T>` reads from its top. It can do the general thing because its IL interpreter runs
each type's `[DebuggerTypeProxy]`. It buckets a collection over 100 into `[0..99]`,
`[100..199]`, … and does that to plain arrays too.

**hexdbg pages instead of bucketing.** DAP has a first-class mechanism for a large
collection — `indexedVariables` on the variable and a `start`/`count` window on the request
— and the elements of a view are indexed children while `Raw View` is a named one, so
`namedVariables: 1` with `indexedVariables: 1000` says exactly the right thing. sharpdbg's
buckets are a pre-DAP VS presentation. This is the one place hexdbg deliberately does not
follow the arm that has the feature.

**Why it is a table and not a mechanism, and what that costs.** The .NET mechanism for a
view is `[DebuggerTypeProxy]`, which the BCL puts on all of these types, and 2026-09-05
measured that into Phase 3: a proxy's members are computed by user code, so honouring it
means constructing the proxy in the debuggee. `engine/src/collections.rs` is therefore a
deliberate stopgap — a hardcoded reading of known layouts, recognised **by type identity,
never by duck-typing**, and **falling back to the raw expansion whenever the fields are not
where it expects**, so a future BCL that moves one degrades to the old behaviour instead of
reporting confident nonsense. `LinkedList<T>`, `SortedDictionary<K,V>` and `SortedSet<T>`
are deliberately absent, because presenting them means walking a structure rather than
reading a field; the corpus carries one of each so the fallback is measured, not assumed.

Six shapes, five of which can produce a plausible wrong answer rather than an obvious
failure — which is why each has a local of its own:

| shape | the trap |
|---|---|
| `List<T>` | the backing array is longer than the count; the slack holds defaults |
| `Queue<T>` | a circular buffer, so the array in order is not the contents in order |
| `Stack<T>` | enumerates the reverse of its array |
| `Dictionary<K,V>`, `HashSet<T>` | a removal leaves a hole that iteration must skip |
| `Collection<T>` | not a collection itself; the elements are in the `List<T>` it wraps |

**Two things had to be measured rather than remembered, and both would have been wrong.**
First, the entry layouts: `Dictionary<K,V>.Entry` spells its fields lowercase — `hashCode`
(uint), `next`, `key`, `value` — while `HashSet<T>.Entry` spells the same idea capitalised
and with a differently-signed hash, `HashCode` (int), `Next`, `Value`. Second, and this one
was written the wrong way round first and caught by the corpus: **a freed entry's `next` is
-2, not -3**. It holds `StartOfFreeList - freeList` with `StartOfFreeList` = -3, and
`freeList` is -1 until something has been freed, so the *first* removal writes -3 - (-1).
Taking -3 as the boundary lets the first hole in any collection through, and it is a
plausible-looking hole: `Dictionary.Remove` clears a reference key, so the entry reads as a
real element with a **null key and the removed value**. The rule is the one the BCL's own
enumerator uses: live when `next >= -1`. A collection that has only ever been added to
cannot ask this question, which is exactly why `corpus/Views` removes an element.

**A dictionary's child is named by its key** — `["origin"]` valued `(0, 0)` — which is what
`DebugViewDictionaryItem<K,V>`'s own `[DebuggerDisplay("{Value}", Name = "[{Key}]")]` asks
for. sharpdbg folds both into the value instead (`[a] = 1`), the same `Name =` defect
already recorded against it under `[DebuggerDisplay]`, showing up in a second position.

**But only when the key renders as a scalar**, and the rest of the suite is what forced
that. `nc-evalarraysindexers` has a `Dictionary<MyInt, MyString>`, and an object key renders
as `{Ns.MyInt}` — the same text for every entry, so all five children came out named
`[{VSCodeTestEvalArraysIndexers.MyInt}]`. DAP addresses a child by name, so `setVariable` on
the third of them would have written the first. A non-scalar key falls back to `[i]`, which
keeps every name unique; the keys stay exact under `Raw View`. The rule is by key *type*, so
a collection does not change how it names its children as its contents change. Only a corpus
with an object-keyed dictionary in it could ask this, and ours had one only because a ported
netcoredbg test brought it.

**A ninth sharpdbg defect, still unfiled.** In a dictionary view the value side is
`ToString()`'d rather than rendered as a debugger value: `Dictionary<string, Point>` lists
`[origin] = Views.Point`, the default struct `ToString`, where the same `Point` in a
`List<T>` renders by its `[DebuggerDisplay]` as `(1, 2)`. Only a dictionary whose values
are a type with a meaningful display can see it — for an `int` value the two coincide.

**A hexdbg bug the corpus found on the way.** `[DebuggerDisplay("Count = {Count}")]` on a
type whose `Count` is **inherited from a generic base** rendered as
`Count = <error: … does not contain a field named 'Count'>` instead of falling back to
`{Ns.Type}`. The accessor lookup walked base types through the metadata `extends` token and
stopped when it was not a TypeDef — and a generic base class is a TypeSpec. Every container
here has one. Fixed by walking the value's type hierarchy (`ICorDebugType::GetBase`), which
is what the field walk beside it already did; seen on `ObservableCollection<int>` and on
`SortedDictionary`'s inner `TreeSet<T>`.

**`setVariable` goes through the view's own paths.** A view's child is not a member of the
value — element `[2]` is a slot of a backing array, and not even slot 2 once a queue has
wrapped or a stack is read from its top — so asking the collection for a field named `[2]`
would either fail or, worse, succeed against the wrong thing. `values::view_child_source`
computes the same path the read came back on, and the expansion and the set share the entry
walk so a set can only ever follow a route a read produced.

174 divergences under the new scenario, all adjudicated: 63 on the sharpdbg pairing (2
`expected`, 61 `gap`) and 111 on hexdbg's (3 `expected`, 108 `gap`).

Elsewhere in the suite the change reached the collections already sitting in other corpora:
86 divergences across nine scenarios — `graphs` (17), `nc-srcbreakpointresolve` (20),
`nc-evalarraysindexers` (18), `collections` (12), `basics` (6), `display` (4), `asynciter`,
`generics`, `nc-extensionmethods` (3 each) — every one the same cause and recorded under one
note. **`SortedList<K,V>` is a deliberate omission**: it is array-backed like the rest, but
as *parallel* `keys` and `values` arrays, a shape the table does not have a variant for yet,
so it falls back. Adding it is small and is the obvious companion to the item below.

### Primitive evaluation, and two netcoredbg bugs it found (2026-09-12, Windows)

Phase 3's M1b gave hexdbg C#'s primitive operator semantics — literals, the operators,
casts, `sizeof`, a real `decimal` — so a thousand backlog entries refused on their *shape*
became answers. **83 divergences re-opened across four scenarios and were triaged into four
classes.** Two of them are gaps on netcoredbg, and both are the kind only a differential
test finds, because both look right until something independent disagrees.

- **`sizeof(T)` is an `int`, and netcoredbg calls it a `uint`.** All 24 of `nc-sizeof`'s
  expressions, under both spellings. ECMA-334 12.8.19 is explicit — "the result of sizeof
  is of type int" — and Roslyn folds every one of them to an `int` constant. The *values*
  agree on all 24; only the DAP `type` field differs, so this is netcoredbg naming the type
  wrongly rather than either arm computing a wrong size. `gap`.
- **netcoredbg misses C#'s implicit constant expression conversion (standard 10.2.11).**
  `1u + 1` is `uint`, not `long`: ordinary binary numeric promotion would widen `uint` and
  `int` to `long`, but `1` is a *constant* that fits in `uint`, so C# converts it and the
  pair stays `uint`. netcoredbg answers `long`. `1UL + 1` is `ulong` for the same reason and
  netcoredbg refuses it outright with CS0019. `gap`. The rule is subtle enough that hexdbg
  got it wrong first too, and what settled it was asking Roslyn rather than arguing from the
  standard: `tools/roslyn-oracle --constants` binds the expression in a real
  `CSharpCompilation` and reports the type it gave it.

The other two classes are `expected`. **50 of the 83 are the same C# diagnostic word for
word**, with netcoredbg carrying the compiler's `error: ` / `error CSxxxx: ` prefix into the
DAP `message` field — hexdbg's wording comes from matching Roslyn over 5,110 corpus
expressions, not from copying netcoredbg, and the two arriving at the same sentence
independently is the result worth noting. The last two are `1 && 1`, where netcoredbg says
"Cannot implicitly convert type 'int' to 'bool'" and hexdbg reports CS0019; both name a
real fault, and only `int` takes that shape.

**The harness caught a bug in the new evaluator that its own corpus could not.** `??` was
answered by returning the left operand whenever it was not null — which is right on every
example, because a value type is never null, and that is exactly why C# reports CS0019 for
`test_int ?? x`. The 5,110-expression corpus missed it because `??` was only ever asked with
a `null` or a `string` on the left. netcoredbg refused those expressions, hexdbg answered
them, and the differ made the disagreement unavoidable. `??` is now in the operand-type grid
for every type on both sides.

**One harness fix went in with it: a stale-binary warning.** `HexDbg._discover` prefers
`target/release/hexdbg.exe` over `target/debug/`, so `cargo build` alone leaves an older
release binary in place and the whole suite diffs code that is no longer there — a *green*
run that measures nothing, which is the one failure mode this harness cannot otherwise
catch. It cost a 15-minute run on the day. The adapter now compares the binary's mtime
against every `.rs` under `hexdbg/crates` and says so.

### Evaluating through a view

Done straight after, because the view had already made it cheap: **`list.Count` and
`list[2]` now evaluate without a func-eval.** `Count` is a property and `[i]` goes through
`get_Item`, so Phase 1 refused both; but for a viewed collection the count and the element
are in fields the view has already read.

**`Count` applies to every layout. Positional indexing applies only to `List<T>`**, and
that distinction is the whole of the care here (`collections::indexes_by_position`):

* `Dictionary<K,V>`'s indexer is `this[TKey]`, so **`d[0]` on a `Dictionary<int, string>`
  is a lookup of the key `0`, not the first entry**. Answering it out of the view would be
  wrong in the quietest possible way — a real value from the wrong place — and in a corpus
  where keys often are `0, 1, 2` the two coincide and hide it.
* `Stack<T>`, `Queue<T>` and `HashSet<T>` have **no indexer at all**, so `s[0]` is not a C#
  expression and the refusal is the correct answer.

The view still *presents* all of them as `[0]`, `[1]`, …, and `setVariable` addresses those
children by name. Presentation of position and expression syntax are different questions,
and conflating them is how a debugger invents a language semantic that does not exist.

`nc-evalarraysindexers` is where this got checked against the real thing, and it says two
useful things. **In range the arms now agree** — `lists[4]` is `"four"` on both — so the
view's positional index gives the same answer as netcoredbg's actual `get_Item` func-eval,
which is the closest thing to a proof that the layout reading is right. **Out of range they
diverge, and not in hexdbg's disfavour**: `lists[5]` answers `success: false` with
`Index was outside the bounds of the array.`, while netcoredbg reports the throw as a
**successful** evaluation whose value is the exception object, `{ArgumentOutOfRangeException}`
— the recorded 52-path finding, met again from a new direction.

**A string-keyed `dict["c"]` is deliberately not done, and it is not the freebie it looks
like.** The view names children by *rendered* key, so a lookup could match on that text —
but a `Dictionary` with a custom comparer breaks it: under `StringComparer.OrdinalIgnoreCase`
C# finds `d["C"]` and a rendered-text match does not, so the lookup would be *incorrectly
refused*. Detecting the default comparer is not simple either, since `_comparer` is non-null
even by default for string keys. It wants the real evaluator, or a comparer check written on
purpose.

One record-quality item this left behind: in `nc-evalarraysindexers` the `.success`,
`.result` and `.type` entries for `List<T>` index paths still match by value and so did not
re-open, but their **note now gives the wrong reason** — it says hexdbg refuses the indexer
as Phase 3, which is no longer why those paths differ. They want re-noting on the next
triage pass of that scenario.

And one thing this does **not** close, and — measured on 2026-09-10 — could not have:
`Shapes.Bag` is still a leaf, but not for want of an object-level `Raw View`. Its `Count`
is a property and its `Total` lives on a proxy, both Phase 3; sharpdbg's `Raw View` honours
`Never` exactly as its expansion does and exists to escape a `[DebuggerTypeProxy]` ("The
`Raw View` that was not the fix", below).

Still open on §4C: `DebuggerTypeProxy` (Phase 3, and the object-level `Raw View` with it,
since that is what it escapes from), a non-public members node, hex/decimal formatting,
`$returnValue`, and `$exception` in `evaluate`.

### Method calls, and a CoreLib body that is not a program (2026-09-14, Windows)

Phase 3's M3a: the binder. A call is bound to a method by name and argument list and run
through the interpreter M2 built, with no func-eval. 247 divergences on the hexdbg
pairing, triaged into 22 classes, all 37 scenarios green.

**Reading the diff the other way round found the only wrong answer of the milestone.** The
usual reading is "netcoredbg answers, hexdbg refuses" — that is the gap list, and it is
where attention goes. The other direction, "hexdbg answers and netcoredbg refuses", had
three rows, and one of them was `this.Calc1()` answered `15`. C# forbids it: `Calc1` is
`static` on `test_this_t`, so naming it through an instance is CS0176 and netcoredbg was
right to refuse. **A binder that is too permissive produces a plausible number, not an
error**, so it cannot appear in the gap list at all. `MethodCallTest.Calc1()` and
`MethodCallTest?.Calc1()` were the same bug. The fix is that C# has three receiver
situations and not two: `x.M()` (written, so a static `M` is CS0176), a bare `M()` (the
frame's `this` is to hand and a static `M` is fine), and `T.M()` (no instance, so an
instance `M` is CS0120).

**netcoredbg answers a watch expression by loading an assembly into the debuggee.**
`TestVoidReturn()`'s body is a single `Console.WriteLine`. netcoredbg func-evals it and
answers "Expression has been evaluated and has no value" — which means the call ran, which
means `System.Console.dll` was loaded and the debuggee's stdout was written to, as a side
effect of a watch expression. hexdbg refuses, saying the type is not loaded, and **that was
measured rather than assumed**: at that stop the process holds three modules,
`System.Private.CoreLib`, `VSCodeTestEvaluate` and `System.Runtime`. This is
netcoredbg#238's family — a debugger changing the program it is inspecting — one level
further out than the property case, because what changes is the process.

**And it evaluates a breakpoint condition the same way.** `nc-breakpoint` sets a condition
`method_with_exc()` on a line breakpoint. netcoredbg runs the method, which constructs and
throws an exception, and then reports that the condition "must evaluate to a boolean
operation, result type is System.Exception". hexdbg binds the call, interprets it, reaches
`newobj` and refuses: "the interpreter does not allocate in the debuggee; an allocation is
a func-eval". Both arms fail the condition. Only one allocates an object every time the
line is reached.

**Some CoreLib bodies are placeholders the runtime replaces, and the IL we are handed is
not the IL that runs.** `RuntimeHelpers.GetMethodTable(object)` is literally
`return GetMethodTable(obj);`, with a comment upstream saying the JIT substitutes it, and
`Object.GetType()` reaches it. Interpreting it recursed until `cil::Budget`'s frame limit
stopped it — the budget worked, and its message (`ran out of call frames`) named nothing a
reader could act on. A call whose target is the executing frame's own method with the same
arguments is now refused by name: same method, same arguments, and nothing in between that
could have changed anything, so the next iteration is identical and the check is exact
rather than a heuristic.

This is a boundary on interpreting CoreLib at all rather than one method's quirk. It is
worth knowing before M5, whose gate runs `Enumerable.Where`, and before M6's
`[DebuggerTypeProxy]` constructors.

**Which interpolated strings are answerable depends on what Roslyn compiled them to, and
the hole types decide that.** `Shapes.Person.Full` is `$"{First} {Last}"` — all holes are
`string`, so Roslyn emits `String.Concat(string, string, string)`, which M3a answers as an
intrinsic with no allocation. `Point.ToString()` in `generics` is `$"({X},{Y})"` — the
holes are `int`, so Roslyn emits a `DefaultInterpolatedStringHandler` held in a local and
written through a managed pointer, which is §8 question 1's struct copy and is M3b. Two
expressions that look identical in source, and the difference between them is not
"interpolation is hard" but which of two lowerings the compiler chose.

**A primitive receiver has no class, and the runtime says so in an HRESULT.** `GetClass` on
an `int`'s `ICorDebugType` fails with `CORDBG_E_CLASS_NOT_LOADED`; that is not a transient
failure but the runtime saying there is no such thing, and `intToString.ToString()` is
twelve expressions of it in `nc-evaluate` alone. Those are answered from the value instead.
**A `string` is not one of those** — it is a real object with a real class — and routing it
with them replaced `s.WordCount(...)`'s "no such method" with a sentence about computed
receivers, which is a worse answer to a different question.

**Extension methods now refuse with C#'s own CS1061, clause included.**
`lists.ElementAt(0)` says the type "does not contain a definition for 'ElementAt' and no
accessible extension method 'ElementAt' accepting a first argument of type
'System.Collections.Generic.List<string>' could be found". The clause is not decoration: an
extension method is a static method of some other class entirely, and finding one is a scan
of every `[Extension]` type in scope, which is M3b. netcoredbg answers the same call with
`error: 0xADDR`.

**Two message defects of our own, both caught by this triage rather than by reading the
code.** `Value::Str` put a Rust enum name in a user's watch window — "reading a field of a
Str on the stack" — which is the defect M2a recorded from the other end, where a `Debug` of
a decoded instruction leaked and `Instr::mnemonic` was written because of it.
`ValueKind::describe` exists now, and its test asserts the `Debug` form is *absent* rather
than that the readable form is present, because the next leak will be a different variant.
And "no overload for 'X' takes arguments of these types" is true and useless; it is C#'s
CS1503 now, naming which argument failed and both types.

**A process failure worth recording, because the harness caught it and a person would not
have.** `difftest`'s hexdbg adapter warns when the release binary is older than the
sources. A source file was edited *while a dump was in flight* — not built, only edited —
and the warning fired mid-run and was **captured into a recorded value**, where it showed
up in triage as a divergence in `nc-nojmcexceptionbreakpoint`. No captures were mixed,
because nothing was built; but the rule in `NEXT.md` that says "do not build while a dump is
in flight" has a second half: **do not edit either.** The run was discarded and re-taken.

### Everything generic, and a type the debugger built (2026-09-15, Windows)

Phase 3's M3b: generic instantiation from all three of `EVALUATOR.md` §8 question 2's
sources, the tokens that carry one, extension methods, and `Object.ToString()`'s
reflection spelling. 264 divergences on the hexdbg pairing, triaged into
20 classes (`tools/triage_classes_m3b.json`, every item claimed exactly once), all
37 scenarios green. `nc-generic` went from 261 refusals to 103 agreements
out of 143 expressions, and the rest of it is two classes recorded against netcoredbg.

**Reading the diff the other way round found netcoredbg wrong twice, and this time the
verdicts land on the oracle.** `ttt.test3<char>('a', "string", 'a')` is valid C# — the
first parameter is `T`, which is `int`, and `char` converts implicitly to `int` — and hexdbg
answers `'a'` where netcoredbg says `error: 0xADDR`. And
`uninitialized.uninitialized?.test3<string>(...)`, where the first `uninitialized` is a
null local, is a `NullReferenceException` in C#; hexdbg says so, netcoredbg says the *name*
does not exist. M3a found its one wrong answer in this direction; the direction is worth
reading every time, whichever way it comes out.

**Two engine defects the run found, both wrong answers rather than refusals, both fixed
before triage.** `linked.head.Previous` read as an object where the program has `null`:
the getter is `prev == null || this == list.head ? null : prev`, and `this` had one
interpreter handle while `list.head`, read out of a field, had another, so two references
to the same object compared unequal. Handles are keyed by object address now — one object,
one handle — which is the identity the runtime uses. And a `Lazy<int>` row refused with
`fe-prefixed (0xADDR) at IL_0001`: an unnamed opcode whose byte the capture normaliser had
masked, so the recorded refusal could not say which opcode it was. It was `volatile.`,
which an interpreter steps over; every `FE`-prefixed opcode is named now, and
`ValueForDebugDisplay`, `IsValueCreated` and `IsValueFaulted` agree with netcoredbg.

**The debugger builds `int` as a type, and the runtime then types the value as a struct.**
`ICorDebugClass2::GetParameterizedType` is the only way the API offers to spell `int` as a
type argument — `System.Int32`'s class, as a value type, over nothing, which is what
netcoredbg does too — and a static read through `TestGeneric<int, string>` built that way
comes back typed `VALUETYPE` of that class rather than `I4`. The bytes are the same. The
first M3b build rendered `TestGeneric<int, string>.static_i1` as `{int}` and refused to
assign to it as a struct; the value layer recognises a primitive by its class now. A
related leak was caught by one probe and never reached a run: mapping an *enum* to its
underlying integer, which the interpreter's stack needs, must not reach the renderer, or
`enumUnary` reads `1` where the value column says `TWO`.

**Extension methods are found, and then the body refuses, and the refusal moved from wrong
to right.** `s.WordCount()` binds to the right one of three overloads with the receiver as
its first argument, and its body is `str.Split(new char[] {...}, ...).Length` — `newarr` on
the first line. The class moved from CS1061 ("no accessible extension method", true of the
type and wrong about the language) to "the interpreter does not allocate", which is the
rule. `lists.ElementAt(0)` binds to `Enumerable.ElementAt<TSource>` in `System.Linq` and
refuses with CS0411: inference is deliberately the narrow kind, and walking
`List<string>`'s interfaces to `IEnumerable<string>` is not in it. netcoredbg answers all
of these by func-eval.

**`Exception.Source` and `Exception.TargetSite` are one refusal deeper.** M3a stopped
both at a `MethodSpec`; M3b resolves it and the getters run into the reflection path that
builds a `RuntimeMethodInfo`, which allocates. Same rows, same verdict, re-noted — and the
reading `NEXT.md` item 7 predicted from the source, that `Source` walks into `TargetSite`,
held.

**The property rows on generic types are new, and most of them agree.** `Span<T>`,
`ValueTuple`, `SortedList<K,V>`, `LinkedList<T>`, `SortedSet<T>`, `Lazy<T>` all list their
properties for the first time. What is left on them is exactly what `EVALUATOR.md` says is
left: the indexer row (M4), a getter returning a struct or a `ref T` (§8 question 1's
copy), and `initobj` on a `Nullable<T>` local (the same copy). One pre-existing hole
became visible and was closed: expanding a property row re-read it by *field* name only,
so `linked.First`'s children were one `<error>` row; the session falls back to the getter
now.

**A struct receiver, a decimal argument, and `point.ToString()` are still owed**, and the
brief for them is measured rather than assumed: one expression closes with the copy alone,
and it also needs `Decimal.op_Addition` answered in-process. It is its own item now.

### The struct copy, and two crashes the suite caught (2026-09-15, Windows)

M3c built `EVALUATOR.md` §8 question 1: a value type on the interpreter's stack is a copy
the interpreter owns, a `cil::Value::Struct` field map, and a getter that mutates it mutates
our bytes rather than the debuggee's. The load-bearing change was making the interpreter's
frames an **explicit stack**: a struct getter's `this` is a managed pointer into its
caller's frame, which M3's Rust-recursion frames could not reach, so it was refused by name.
The value-type opcodes came with the copy (`initobj`, struct `newobj`, `ldind`/`stind`,
`box`/`unbox`, `constrained.`, `conv.ovf`), the engine feeds real struct data through
`to_stack` and reads `decimal` (with an `op_Addition` intrinsic) and null-`Nullable<T>`
back, and `cargo test` went 171 → 182.

**What the differential run added over the unit tests was the two ways this crashes**, and
neither was reachable from a hand-written arena body. Interpreting the `decimal`
constructor (`11.1M`) reaches deep CoreLib generic-math code that recursed the engine's
value walk until the controller thread **overflowed its stack and aborted the whole
process** — the `varClass.GetDecimal()` set in `nc-variables` showed it as
`adapter exited before responding to setVariable`. And `zero_of` treated `System.Int32` as
a struct — it *is* a value type through `GetParameterizedType`, the only way the API spells
`int` as a type argument — and recursed its own `m_value`, which `Lazy<T>.Mode` hit through
a `Nullable<enum>` default. The first is contained by a depth guard that refuses a runaway
value walk (the value-walk analogue of §8 question 5's budget: a debugger must refuse, never
crash); the second is fixed, and `Lazy<T>.Mode` now renders `null` and **agrees with
netcoredbg**. A live 37-scenario run is the only place either surfaced: a green unit suite
and a green arena said nothing about them.

**The rows that stayed a gap, all because netcoredbg func-evals where hexdbg will not:**
`Delegate.Method` and `Exception`-family getters that now run one indirection further, into
an allocation; `SortedSet.Min` and `LinkedListNode.ValueRef`, a struct-with-children and a
`ref T` a synthetic cannot spell (the getter runs and returns — the copy works — but a
computed value carries no expandable node); `mcTest3.Calc1(1.0M)`, whose arithmetic is right
but reads `decimal.One` as its uninitialised `.cctor` storage, 0 (§8 question 3, the same
cause as `static_property_i2`); and `point.ToString()`, whose interpolation handler
allocates. Five classes, in `nc-evaluate`, `views` and `generics`, each recorded with its
own note. What is left of M4 is the indexer expression, which the copy unblocks.

### Indexers, and the interface table that turned out to gate them (2026-09-18, Windows)

M4. `simpleInt[0]`, `dict["c"]`, `grid[i, j]`, `twoDimInt[i1, i4]` — the 697-entry slice the
evaluator backlog put last, and the one concentrated almost entirely in a single scenario.

**The headline is a corroboration, not a count.** Every indexer value hexdbg now answers is
answered identically by netcoredbg *and* sharpdbg — value and type, on all three arms:

| expression | netcoredbg | sharpdbg | hexdbg |
|---|---|---|---|
| `simpleInt[0]` | `0` | `0` | `0` |
| `simpleInt[i1 + i4]` | `555` | `555` | `555` |
| `twoDimInt[1,1]` | `111` | `111` | `111` |
| `twoDimInt[i1,i4]` | `9` | `9` | `9` |
| `indexAsString[1,1]` | `6` | `6` | `6` |
| `multiArray[i1,i0]` | `104` | `104` | `104` |
| `grid[1,2]` | `9` | `9` | `9` |

**564 of the 1,142 entries in `nc-evalarraysindexers` went stale** — half the file's recorded
gaps stopped describing anything. (Not all 564 are M4's: the file carried staleness from
earlier milestones too, and the prune still waits on the other two platforms' archives.)

**Interface dispatch was not on the milestone's list and gated most of it.**
`override_on_type` walked the class chain, matched on name and *signature bytes*, and skipped
`newslot` methods — which is what C# marks every implicit interface implementation with. So
`callvirt IEqualityComparer<T>::GetHashCode` on a real comparer, and a `constrained.` call to
`IComparable<T>::CompareTo` on an `int`, both came back as the interface method itself and
refused for having no IL body. Three things had to be true before a dictionary lookup could
run at all:

- The table read from `InterfaceImpl` and `MethodImpl`, in **two passes** — a type whose own
  rows name the interface first, then the plain most-derived match. C# maps an interface
  method on the type that *declares* the interface, and a `new` method with the same name and
  parameters has its own slot; one pass cannot tell them apart.
- Signatures compared as **C# names rendered under the instantiation**.
  `IComparable<int>::CompareTo(!0)` and `Int32::CompareTo(int32)` are never the same bytes and
  are always the same method.
- The implementation the map names put back through the **ordinary override walk**, because a
  derived class may override an implementing method without re-declaring the interface, and
  that override is what runs.

**A string has no class chain, and that is worth writing down.** `values::hierarchy` walks
`GetBase` from a `CLASS` or a `VALUETYPE`; a string's element type is `ELEMENT_TYPE_STRING`,
so the walk came back empty and every interface on `System.String` was invisible —
`SortedList<string, V>` dispatches on `IComparable<string>::CompareTo` for every lookup. The
same mapping `virtual_target_of_type` already made for primitives fixes it.

**What the milestone measured that it could not fix, each a recorded class:**

- **A literal string key.** `dict["c"]` finds `get_Item`, binds it, interprets it, and the
  real comparer then hashes the key by reading its characters through the address of
  `_firstChar` — which a string this evaluation built does not have. A *live* string key gets
  further (`dictmsmi[myStrings[4]]` reaches `RuntimeHelpers.TryGetHashCode`), so this is about
  synthetic strings, not about string keys. The alternatives are allocating the string or
  reimplementing the runtime's hash; both are ruled out.
- **`Dictionary<int,V>`.** Reaches `EqualityComparer<TKey>.Default` for a value-type key,
  which the runtime creates on demand. An allocation is a func-eval.
- **`Span<T>`.** Reaches `RuntimeHelpers.GetMethodTable`, whose IL calls itself with its own
  arguments — the placeholder shape the JIT replaces. The engine detects it and refuses by
  name. netcoredbg answers `error: 0xADDR` here, so the refusal is the more useful of the two.
- **`SortedList<string,V>`.** Now dispatches, runs into CoreLib's culture path, and fails with
  `GetFieldValue failed: E_INVALIDARG`. **Diagnosed and fixed the same day** — see the section
  below; it was `System.String._stringLength`, and these eight rows now join the literal-string
  key class above.

**Two things the milestone corrected in the record rather than in the code.**
`TestTimeOut()`'s entry in `nc-evaluate` had the wrong cause: it was recorded as a func-eval,
and the real blocker was `ArgumentOutOfRangeException.ThrowIfLessThan`'s `constrained.` call
on `IComparable<T>`. With the table built, the guard runs and the evaluation stops at
`Thread.SleepInternal`, which is where it always should have stopped. And the `views` indexer
row's note said "the fix is M4" — it is not. Both oracles list an `Item` row whose value is
`{System.Reflection.TargetParameterCountException}`, because both func-eval `get_Item` with no
argument. Listing the row is defensible; copying that value is not, and hexdbg cannot produce
it without the func-eval it refuses. Left unbuilt.

**A throw is still presented as a refusal**, and M4 is where that stopped being a
one-row curiosity: `simpleInt[11]` runs the real getter, `ints[11]` throws, and hexdbg reports
`success: false` with a reason. §8 question 4's settled rule follows vsdbg — `success: true`,
the exception, `presentationHint.attributes ["failedEvaluation"]`. Twelve rows now sit on it.
It is a session change, not evaluator work. (Built 2026-10-25, merged 2026-10-26: "A throw
answered as a throw, and `presentationHint` in the capture", below.)

### A string's length is not a field ICorDebug will read (2026-09-18, Windows)

Item 10, and it is a small finding with a disproportionate reach: every `SortedList<string,V>`
lookup runs `String.CompareTo`, and `String.CompareTo` stops on its own first line.

The eight `slist["one"]` rows M4 left behind refused with a bare
`GetFieldValue failed: E_INVALIDARG (0xADDR)`, recorded as a gap whose note said outright that
the cause was **not** diagnosed. The recorded first move was not a fix but a message: name the
field, the type that declares it and the receiver's runtime type. One run later:

```
reading 'System.String._stringLength' declared by 'System.String' on a 'string' failed:
GetFieldValue failed: E_INVALIDARG (0xADDR)
```

The class and the receiver agree. **ICorDebug does not expose a string's internals as fields**
— a string is an `ICorDebugStringValue` — so the read was never going to work, and the
hypothesis in the note (a wrong type or instantiation from M4's new interface dispatch) was
wrong. `_stringLength` is now answered from the string itself, **in UTF-16 code units**, which
is what the CLR's `Length` counts and not what a Rust `String::len()` returns.

**The scenario gained `text.Length` for it, and that immediately scored a second finding.**
netcoredbg answers `The name 'text.Length' does not exist in the current context`; sharpdbg
and hexdbg both answer `5` typed `int`. This is the ROADMAP §4B finding already on record for
an *array* local, now measured on a string, with a second independent arm agreeing against
netcoredbg.

**A caveat on a check this repo relies on.** `NEXT.md` says to grep the release binary for a
string only the new code has, because a green suite cannot catch a stale binary. Here that
check produced a **false negative**: `"_stringLength"` is only ever *compared against*, and
rustc compiles a short `&str` comparison into inline constants rather than storing the
literal. The check is sound for a string the code **emits** and unsound for one it only
compares. Behaviour is the ground truth, and one scenario answers it in two minutes.

### A static read that named what it was reading, and two HRESULTs that never licensed the sentence (2026-09-19, Windows)

Item 12 was raised on the Mac against a bare `E_FAIL`. It had two halves: stop claiming to
know which case a failed static read is when the HRESULT does not say, and make the static
read path name what it was reading. **Doing the second half first answered the first, and
widened it**: on this box the defect is not `E_FAIL` at all.

`values.rs::static_read_error` mapped three HRESULTs onto one confident sentence — *"the type
has not been loaded by the runtime, so its static fields have no storage yet"*.
`eval/memory.rs::read_static` said nothing about which static it had failed to read, which is
the whole reason the original divergence took a throwaway patch to diagnose. Naming it is
`read_field`'s treatment (`describe_field_read`, added with item 10) and the case for a static
is stronger: a static reached by the *interpreter* inside a CoreLib body has nothing in the
user's expression to identify it.

**With the name in place, one re-dump diagnosed all 28 re-opened rows.** The refusals now read
`reading the static 'System.IntPtr.Zero' declared by 'System.IntPtr' on 'nint' failed: …`.
Measured on win-x64, CoreLib 10.0.1:

| HRESULT | rows | the static |
| --- | --- | --- |
| `CORDBG_E_CLASS_NOT_LOADED` | 8 | `System.SR.s_usingResourceKeys`; `nc-evaluate`'s `test_nested_3` |
| `CORDBG_E_STATIC_VAR_NOT_AVAILABLE` | 16 | `System.IntPtr.Zero` on `nint` (10); `EqualityComparer<MyInt>.<Default>k__BackingField` (6) |
| bare `E_FAIL` | 0 | (macOS's case; this box never produced one) |

**`CORDBG_E_STATIC_VAR_NOT_AVAILABLE` was the false one here, and `System.IntPtr` is the proof.**
The sentence said a type had not been loaded, about the type of the value being expanded. What
the HRESULT actually means is in coreclr: `CordbClass::GetStaticFieldValue2`
(`src/coreclr/debug/di/rsclass.cpp`) returns it at one site, when the static's address comes
back null, and the comment at that return reads **"type probably wasn't loaded yet"** — the
runtime hedges where this engine did not. `System.IntPtr` declares exactly one static,
`public static readonly nint Zero;`, never written and with no `.cctor`, so storage for it is
never allocated and there is nothing at an address to read. Nothing to do with loading.

Each arm now names its own HRESULT and says only what that HRESULT licenses.
`CORDBG_E_CLASS_NOT_LOADED` keeps the confident sentence, because it earns it. The other two
get item 11's hedge, for item 11's reason: name the readings that exist, say which one this
engine will not resolve by running code, and do not choose on evidence that cannot choose.
**Naming the HRESULT in the message is the part that should not have needed saying** — the
diagnosis above required a throwaway patch precisely because it was missing, twice now, on the
Mac and here.

**The re-triage was the task and it came to 31 rows in five classes**, checked with
`tools/triage_coverage.py` before recording (31 claimed exactly once, none contested, none
unclaimed):

* 10 `nc-evaluate` `Delegate.Target` rows — **a cause the class they sat in did not cover.**
  They were under the M2b property-row note, whose three causes are allocation, a method with
  no IL body, and an unimplemented opcode. This is none of them. `Delegate.GetTarget()` is
  `return (_methodPtrAux == IntPtr.Zero) ? _target : null;` — a single `ldsfld` is the only
  thing between hexdbg and an answer both oracles pay a func-eval for. Recorded apart, `gap`.
* 6 `nc-evalarraysindexers` `dictmims[…]` rows — `EqualityComparer<MyInt>`. The note used to
  assert the comparer had never been loaded; it now says that is the likely reading and not an
  established one, and records that the HRESULT differs by platform (the Mac measured
  `0x80131522` for these rows and a bare `E_FAIL` for the `int` instantiation).
* 12 `$exception.Message` rows across `nc-exceptionbreakpoint` and `nc-nojmcexceptionbreakpoint`
  — `System.SR.s_usingResourceKeys`, `CORDBG_E_CLASS_NOT_LOADED`. The note's standing claim is
  now the runtime's own answer rather than this engine's inference.
* 2 `nc-evaluate` `test_nested_3` rows — `CORDBG_E_CLASS_NOT_LOADED`, sentence kept.
* 1 `threads` row — `worker-named` against sharpdbg's `<No Name>`, a value pair the already
  recorded thread-count race had not produced before. `flaky`.

37 of 37 green afterwards, negative controls pass, `cargo test` **191**.

**Do not prune from this box.** `python -m difftest.stale captures-win-x64` reports 314 stale
entries and that number is a trap: 49 are the entries this change replaced, and the other 265
are Mac and Linux entries that have never matched a Windows archive (141 `nc-asyncstepping`,
99 `nc-nojmcasyncstepping`, the rest scattered). A prune needs all three archives on one
engine, which is now false again — this box moved and the other two did not.

### The M5 baseline: what three debuggers do with a lambda, measured before designing (2026-09-19, Windows)

`EVALUATOR.md` §5 records M5 as **0 entries** — "nothing recorded; the gate is a new scenario,
not a backlog item" — which is exactly the situation where a design gets written from
assumptions. So it was measured first: two throwaway scenarios against `corpus/Collections` at
the `collections` marker (a `List<int>` of 1000, a `Dictionary<string,int>`), three arms, live,
dumped to a scratch directory and **not committed**. The scenarios were probes; the table is the
finding.

| expression | netcoredbg | sharpdbg | hexdbg |
| --- | --- | --- | --- |
| `x => x` | `SyntaxKindNotImplementedException: Parameter not implemented!` | `The delegate type could not be inferred.` | the Phase 1 refusal sentence |
| `list.Find(v => v > 990)` | same refusal | **991** | argument not evaluated |
| `list.Exists` / `TrueForAll` / `FindIndex` | same refusal | **true / true / 991** | argument not evaluated |
| `list.FindAll` / `ConvertAll` | same refusal | **Count = 1 / Count = 1000** | argument not evaluated |
| `list.Any` / `Count(pred)` / `First` / `Sum` / `Where` / `Select` | same refusal; `list.Sum()` is `error: 0xADDR` | CS1061 | CS1061 |
| `list.AsReadOnly()` | `{ReadOnlyCollection<int>}` | `Count = 1000` | allocation, refused |
| `list.IndexOf(500)` | `500` | `500` | allocation, refused |
| `list.BinarySearch(500)` | `500` | `500` | `leave` is an opcode this interpreter does not implement |

**netcoredbg cannot evaluate a lambda, and the reason is in its source.**
`src/managed/StackMachine.cs` maps a fixed table of Roslyn `SyntaxKind`s onto its own opcodes;
no lambda kind is in it, so the syntax walk falls through to `default:` and throws. The user
sees a .NET exception type name, which is the ROADMAP §5 complaint in its purest form.

**sharpdbg can, and it does it by loading an assembly into the debuggee.**
`DelegateMaterializerCompiler.cs` Roslyn-compiles a helper assembly with a collectible
`AssemblyLoadContext`; `DebuggeeDelegateAssemblyLoader` loads it **into the target process** and
the lambda runs there. That is the same branch Roslyn's own ExpressionEvaluator takes for Visual
Studio. It is worth stating plainly because it is the best contrast this suite has produced: when
M5 lands, the two arms will answer `list.Find(v => v > 990)` identically, one by injecting and
running code in the program under inspection and one without the program executing a single
instruction. **And it means M5's lambda half has an oracle on day one**, which the "0 entries"
row made it look like it would not.

**LINQ is blocked by something none of us guessed: the assembly is not loaded.** Both sharpdbg
and hexdbg refuse `list.Where(...)` with an accurate CS1061, and sharpdbg's Roslyn says why in
so many words — *"The type or namespace name 'Linq' does not exist in the namespace 'System'
(are you missing an assembly reference?)"*. `Collections` never uses LINQ, so the runtime never
loads `System.Linq.dll`, and **a debugger cannot make it load without running code.** hexdbg's
`extension_candidates` already scans every loaded module for `[Extension]`, deliberately
unscoped by `using`; it is correct and there is nothing there to find. The consequence for the
corpus is concrete: **the LINQ half cannot be measured until a corpus project uses LINQ**, and
that project should carry its own answers in locals (`whereCount`, `sumAll`) so the expected
value is one the *program* computed and all four arms read as ordinary data — a better oracle
than any debugger in the suite.

**Two gaps under M5 that have nothing to do with lambdas**, both answered `500` by both oracles:
`list.IndexOf(500)` refuses as an allocation, reaching `EqualityComparer<int>.Default` through
the same door as item 12's `dictis[...]`; and `list.BinarySearch(500)` dies on **`leave`**, so
the interpreter's exception regions are still the stubs M0 left. `leave` is not exotic — C#
lowers every `foreach` to try/finally and every LINQ operator body is a `foreach` — so it gates
the LINQ half before any operator is entered.

**Two netcoredbg defects, new and not filed.** The leaked
`NetCoreDbg.Evaluation+SyntaxKindNotImplementedException: Parameter not implemented!` for any
lambda, and a bare `error: 0xADDR` for `list.Sum()` — an expression it parses fine and then
fails on with no sentence at all. Both are the same class as netcoredbg#240.

The design this produced is `NEXT.md` item 15; `EVALUATOR.md` §5's M5 bullet is its summary.

### M5's first half: a lambda evaluated without the debuggee running anything (2026-09-19, Windows)

The design ([`NEXT.md` item 15](../NEXT.md)) said the lambda half was four pieces and that
sharpdbg would be its oracle on day one. Both held.

**What answers now**, and the second column is why this is a measurement rather than a claim:

| expression | netcoredbg | sharpdbg | hexdbg |
| --- | --- | --- | --- |
| `list.Find(v => v > 990)` | refuses | 991 | **991** |
| `list.Exists(v => v > 990)` | refuses | true | **true** |
| `list.TrueForAll(v => v >= 0)` | refuses | true | **true** |
| `list.FindIndex(v => v > 990)` | refuses | 991 | **991** |
| `list.FindAll(v => v > 998)` | refuses | Count = 1 | allocation, refused |
| `x => x` | leaks a type name | `success:true`, `error: …` | *a lambda has no value of its own* |

**The two arms that can do this agree exactly, and they get there by opposite routes.**
sharpdbg Roslyn-compiles a helper assembly, loads it into the target process through a
collectible `AssemblyLoadContext`, and runs the lambda **there**. hexdbg resolves
`Predicate<T>::Invoke` to `Resolved::DelegateInvoke`, hands the delegate back through
`Memory::invoke_delegate`, and evaluates the lambda's own AST with the element bound to its
parameter — the debuggee executes no instruction. Same values, same types, and one of them
did not touch the program. That is ROADMAP §5's argument as a table.

**Four pieces, and three of them were cut in M0.** `cil::Delegate` and
`Memory::invoke_delegate` have existed since the skeleton; what M5 added is
`Resolved::DelegateInvoke { arguments, returns_value }` — the second token that resolves to
an *operation* rather than a body, after `ArrayAccessor`, and for the same reason: the
runtime provides a delegate's `Invoke` and there is no IL to enter. Deciding a token is one
belongs to the engine, because that is the side that can see the base chain reach
`System.MulticastDelegate`; `cil` only performs it. `Value::Lambda(u32)` holds a lambda of
ours on the same licence as `Value::Str` and `Value::Boxed` — no object in the debuggee, no
identity, never handed back live. And `LambdaLeaves` puts the parameters in scope by
wrapping the existing leaf resolver, so `evaluate_chain`, the binder and the fold are
untouched by it.

**Why these four methods and not others.** `List<T>.Find`,
`FindIndex(int,int,Predicate<T>)` and `TrueForAll` are plain loops over `_items` calling
`match(_items[i])`, with no allocation and no try/finally, and `Exists` is
`=> FindIndex(match) != -1` (`refs/runtime/.../Collections/Generic/List.cs`, 505-560 and
1168). Everything they need, the interpreter already had. `FindAll` takes the same lambda
and refuses on its second line, `List<T> list = new List<T>()`, which is not about lambdas
at all — it is the evaluator-owned heap the design brief deliberately left out of M5, and
its row is recorded apart so it re-opens by itself when that decision is taken.

**Four refusals were written rather than inherited, because the inherited ones lied.**

* `x => x` said the Phase 1 sentence, which lists what the evaluator supports and is already
  recorded as out of date in all four of its clauses. It now says what **C#** says: a lambda
  has no type and no value until it has a target to convert to. All three arms refuse this
  and all three are right; the entry is `expected` on the hexdbg pairing for that reason,
  which is unusual for a row where the arms differ and is the correct verdict — the values
  differ only in wording and DAP does not specify wording.
* `list.Find(v => v.ToString() == "5")` said **"The name 'v' does not exist in the current
  context"** — true of the frame and false about the user's expression, which is the exact
  shape of wrongness item 12 was raised for, one day earlier. It now says `'v'` is the
  lambda's parameter and that a member of one is not evaluated yet. The first re-dump was
  stopped and thrown away to fix this before the archive recorded it.
* `list.TrueForAll((a, b) => a > 0)` names both arities.
* A null delegate **throws** rather than refusing (§8 question 4), and is not handed over.

**What is deliberately not built, with the reason.** A lambda parameter is read as a whole
value only: `p => p.Name.Length > 3` is a chain rooted at `p`, and the chain walk resolves
names against the frame. And the parameter's C# type comes from the CLR stack type, which
III.1.1 widens `bool`, `char`, `byte` and `short` all to int32 — so a `List<bool>` predicate
would read its parameter as `int` and `b => b` then **refuses** in the fold, because an
`int` is not a condition, rather than answering something wrong. Carrying the delegate's own
`Invoke` parameter types through is what fixes both, and it waits for a corpus row that asks.

**netcoredbg's defect here is new and not filed.** Any lambda produces
`NetCoreDbg.Evaluation+SyntaxKindNotImplementedException: Parameter not implemented!` — the
name of an internal type, handed to a user. Its cause is in the source: `StackMachine.cs`
maps a fixed table of Roslyn `SyntaxKind`s onto its own opcodes, no lambda kind is in it, and
the walk falls through to `default:` and throws.

41 rows in `collections`, five classes, checked with `tools/triage_coverage.py` before
recording (41 claimed exactly once, none contested, none unclaimed). 37 of 37 green
afterwards, negative controls pass, `cargo test` **197** — six new arena tests pin what the
interpreter decides on its own: which delegate the receiver names, how many values leave the
stack, whether anything returns, that a null throws, and that a lambda is truthy, because
`Find`, `FindIndex` and `TrueForAll` all open with `if (match == null) ThrowHelper…` and a
lambda that read as false would be rejected by CoreLib before the loop ever ran.

### M5's LINQ half: the binder was the wall, and behind it is a JIT placeholder (2026-09-19, Windows)

The design said the LINQ half needed three things in order: a corpus project that *uses*
LINQ, then `leave`/`endfinally`, then `Value::Boxed`'s reference semantics. The first was
right and necessary. **The other two were never reached, because the real blocker was two
layers earlier — in the binder, before any IL ran.**

**`corpus/Linq` exists so the question can be asked at all.** In a program that never calls a
LINQ operator, `System.Linq.dll` is never loaded, so no arm can resolve `Where`; a debugger
cannot make an assembly load without running code. The project also computes every expected
answer into a local (`countOver3`, `sumAll`, `whereCount`), so the suite checks
`nums.Count(n => n > 3)` against a `3` **the program produced** rather than against a
debugger — neither oracle can be trusted here, since netcoredbg cannot parse a lambda and
sharpdbg evaluates one by loading a compiled assembly into the debuggee.

**What the first run said, and it was none of the three predicted blockers:**

```
'nums.Any(n => n > 8)'  The type arguments for method 'System.Linq.Enumerable.Any'
                        cannot be inferred from the usage.
'nums.Sum()'            ... the best extension method overload requires a receiver
                        of type 'IEnumerable<int>'      -- while holding a List<int>
```

Three C# rules were missing, not approximated:

* **Interfaces in the assignable set.** `base_type_names` listed base *classes* only, walking
  `values::hierarchy`. Every LINQ operator is declared on `IEnumerable<TSource>`, so a
  `List<int>` was assignable to nothing that mattered. Interface rows are now rendered under
  the type's own arguments, which is what turns `List<T>`'s `IEnumerable<!0>` into
  `IEnumerable<int>`.
* **Inference through a constructed type** (§12.6.3). Inference handled a parameter that *is*
  the type parameter (`!!0`) and refused anything else. It now descends both rendered types
  together, so `IEnumerable<!!0>` against `IEnumerable<int>` binds `TSource`. **Failure to
  infer from one argument is no longer fatal** — only an unbound parameter at the end is, and
  that is also what makes a lambda work: `Any(source, predicate)` learns `TSource` from the
  source, and `Func<!!0, bool>` against a lambda contributes nothing, because a lambda has no
  type until its parameter types are fixed.
* **Two overload rules.** A non-generic method is better than a generic one (§12.6.4.3):
  `Enumerable` declares both `Max(IEnumerable<int>)` and `Max<TSource>(IEnumerable<TSource>)`,
  which render identically once `TSource` is `int`, so `nums.Max()` was *"ambiguous between a
  method and itself"*. And a lambda converts only to a delegate whose `Invoke` takes as many
  parameters as it writes (§10.7) — `Where` declares `Func<T, bool>` and `Func<T, int, bool>`
  on one name. **The arity is read from the delegate's own `Invoke` in metadata, not from a
  table of BCL delegate names**, so `Func`'s trailing return type and `Action`'s absence of
  one need no special case and a delegate the debuggee declares works the same way.

**Three operators now answer**, matching sharpdbg: `nums.Last(n => n > 4)` → 7,
`nums.ElementAt(2)` → 9, `nums.Count()` → 5.

**And the wall behind the binder is a JIT placeholder.** `Any`, `All`, `Count(predicate)`,
`First`, `Sum`, `Max` and `Min` all now resolve, enter CoreLib, and stop at the same line:

> the IL body of `System.Runtime.CompilerServices.RuntimeHelpers.GetMethodTable` calls itself
> with the arguments it was given, so it is a placeholder the runtime replaces when it
> compiles the method and there is nothing here to interpret

In .NET 10 those operators open with `source.TryGetSpan(...)`, and that fast path bottoms out
in a JIT intrinsic. `CLAUDE.md` already states the rule: *when a CoreLib body turns out to be
a placeholder the JIT rewrites, the right answer is to refuse and say so, not to reimplement
what the JIT would have done.* The engine is already giving the correct answer. It is the same
door that blocks `Span<T>` indexing.

**So the boundary is not what any of us assumed, and it is worth stating plainly: whether a
LINQ operator is interpretable depends on which CoreLib fast path it happens to take.** `Last`,
`ElementAt` and `Count()` reach `ICollection<T>.Count` or the `IList<T>` indexer and answer.
`Any` and `Sum` reach the span path and cannot. Nothing about lambdas, allocation, `foreach`
or iterators separates the two groups.

**The other refusals, each recorded apart because each is fixed by different work.** `Where`
and `Take` allocate an iterator — the evaluator-owned heap question the design deliberately
left open, and the overload is now resolved correctly, so the lambda *would* be called.
`Contains` binds to `List<int>.Contains` (C# prefers an applicable instance method to an
extension method, §12.8.10.3) and reaches `EqualityComparer<int>.Default`, which is item 12's
door through a third caller. `Select` and `OrderBy` need their second type parameter inferred
from the **lambda's return type**, which is C#'s output type inference and is not built. And
`words.Max(…)` fails on a `string[]` receiver: an SZ array's `IEnumerable<T>` comes from the
runtime, not from `InterfaceImpl` rows, so there is nothing to read and the candidate set is
filtered down before arity is considered.

**One netcoredbg defect this corpus is the first to reach, and it has nothing to do with
lambdas** — these four expressions have none. `nums.Sum()`, `nums.Max()`, `nums.Min()` and
`nums.Take(2).Sum()` come back `success: true` with the result
`{System.Reflection.TargetParameterCountException}`: netcoredbg func-evals the extension
method with the wrong argument count and hands the exception object back as though it were the
value. A client reads that as a value. Same family as netcoredbg#239 through a different door,
and worth filing.

**And one row elsewhere got better.** `nc-extensionmethods`' `lists.ElementAt("first")`
re-opened: it now resolves to `Enumerable.ElementAt<TSource>(IEnumerable<TSource>, int)` and
refuses with C#'s own CS1503 — *argument 1: cannot convert from 'string' to 'int'* — where
before the inference never settled. netcoredbg answers `error: 0xADDR`.

96 rows, fourteen classes, `tools/triage_coverage.py` clean before recording (96 claimed
exactly once, none contested, none unclaimed). **38 of 38 green** — the suite gains a
scenario — negative controls pass, `cargo test` 197.

### The platform axis on the M5 engine: E_FAIL is what macOS says, and the "patch axis" was a race (2026-09-22, Mac)

The M5 zip (`captures-win-x64`, 2026-09-19) carried to the Mac, `captures-osx-arm64` re-dumped on
the same engine, 39 arm-vs-arm rows and 58 win-vs-osx platform rows triaged in four and five
classes (`tools/triage_classes_osx_m5.json`, `tools/triage_classes_platform_m5.json`), all
checked with `triage_coverage.py` before recording, everything green afterwards. Two findings.

**Item 12 made the static-read refusal name its HRESULT, and the two platforms name different
ones for the same read.** On win-x64 (CoreLib 10.0.1) the 2026-09-19 sitting measured
`CORDBG_E_CLASS_NOT_LOADED` and `CORDBG_E_STATIC_VAR_NOT_AVAILABLE` and a bare `E_FAIL` on
nothing. On osx-arm64 (10.0.11) every one of the 33 static-read rows is a bare `E_FAIL`:
`EqualityComparer<int>.<Default>k__BackingField` (the 19 `dictis[...]` spellings, where Windows
reads the static and refuses later at `newobj`), `System.SR.s_usingResourceKeys` (the 12
`$exception.Message` rows), and `test_nested_3`'s static (a type that is certainly unloaded,
`CORDBG_E_CLASS_NOT_LOADED` on Windows). So the 2026-09-18 Mac measurement that raised item 12
was right about the Mac, the Windows sitting was right about Windows, and the engine now says on
its own what that measurement needed a throwaway patch to see. The verdicts do not move —
`gap` on hexdbg arm-vs-arm, because the oracles func-eval an answer — and on the platform axis
the same-refusal-point classes are `expected` (the runtime answers one ICorDebug call differently;
the engine says what each answer licenses) while `dictis[...]` stays `gap`, because on the Mac
hexdbg cannot read a static the Windows runtime hands over and nothing measured says why. **Not
separated: platform from CoreLib patch.** Every non-Windows box is 10.0.1x and Windows is 10.0.1.
The measurement that separates them is a Windows run on 10.0.11 (NEXT.md item 16).

**The ".NET 9 patch axis" was four archives agreeing by coincidence.** `stepping`'s stack after
`await DelayedAsync` on netcoredbg/net9.0 is 13 frames when the continuation runs inline and 5
when it is dispatched to the pool. The 2026-09-19 platform triage had Windows and macOS at
9.0.19 giving 13 and Linux at 9.0.20 giving 5, with an older Linux archive at the earlier patch
giving 13, and attributed the split to the patch while saying the mechanism was not established.
This Mac at 9.0.19, unchanged, gave 13 in its 09-14 and 09-18 archives and 5 on 09-22, in a run
where netcoredbg/net10.0 on the same box took the inline shape. It is the debuggee's scheduling,
the race the arm-vs-arm file already records as `flaky`, and it is recorded that way now on every
pairing: 6 new arm-vs-arm entries, 24 new win-vs-osx entries, and the 48 patch-axis entries on
the other two pairings re-noted in place from `expected` to `flaky` with their fingerprints kept.
The method note: an axis that reads "two platforms agree, one differs" cannot tell a patch from a
race until one box contradicts itself, and only a re-dump on the same box at the same patch can
supply that witness. The archives now hold one.

**The third box, the next morning (2026-09-23).** The Linux archive gave the same static read a
third answer: Windows reads `EqualityComparer<int>.<Default>k__BackingField`, Linux (10.0.12)
answers `CORDBG_E_CLASS_NOT_LOADED`, macOS (10.0.11) answers a bare `E_FAIL` — so the bare
`E_FAIL` is the Mac's alone, on every one of the 33 rows, and the open question moved from "is
the Unix runtime confused" to "why is that instantiation loaded on Windows and not on Linux".
And Linux at 9.0.20 flipped to the inline stepping shape the same morning the Mac flipped away
from it, which is as clean a witness of a race as two boxes can give. Three archives on one
engine, three crossdiffs green, 70 stale entries pruned, 0 left.

**One harness change.** `tools/triage_coverage.py` reads `difftest.crossdiff` output as well as
`difftest.run` output (the crossdiff section header carries the scenario), so a platform triage
gets the same claimed-once / unclaimed / contested check before recording that the arm-vs-arm
triage has had since M2b.

### The evaluator-owned heap, and the placeholder allocation had been guarding (2026-09-23, Windows)

`EVALUATOR.md` §8 question 8's stage 1: `newobj` on a class and `newarr` allocate in the
interpreter's own heap, never the debuggee's, and a built object is an intermediate — one that
reaches the result is refused by the type it would have been. Three full re-dumps of
`captures-win-x64`, because the first two each showed a wall that needed naming before its rows
could be triaged honestly. **All 377 "does not allocate" refusals are gone**; 336 rows re-triaged
in eight classes (`tools/triage_classes_heap_stage1.json`, coverage clean beforehand), 38 of 38
green, negative controls pass.

**The first dump nearly shipped a wrong answer, and the harness could not have seen it.**
`dictis[4]` — a `Dictionary<int,string>` with key 4 — stopped at a `System.SR` resource read,
which is what CoreLib does while *formatting an exception message*. A trace
(`HEXDBG_EVAL_TRACE`, new, in `cil::interp`) showed why: the lookup found the entry, then the
indexer's `Unsafe.IsNullRef` called `Unsafe.AsPointer`, whose IL is the JIT placeholder `throw new
PlatformNotSupportedException()`. Allocation used to be refused at that `newobj`; with a heap
the exception was built, and only the unrelated `SR` read kept the row from saying "threw
PlatformNotSupportedException". **A refusal both oracles disagree with looks the same in a diff
whichever wall it names**, so the difference between "refused, correctly" and "one read away from
a wrong answer" was invisible to the harness and visible only to a trace. The engine now refuses
any `[Intrinsic]` whose whole body is `newobj; throw`, by name — `Unsafe.AsPointer` (303 rows),
`Unsafe.As` (10), `RuntimeHelpers.IsBitwiseEquatable<T>` (1, `nums.Contains(9)`).

**What got further, and where it stopped.** `list.FindAll(v => v > 998)` runs to completion and
is refused as a `List<int>` the program does not have. `nums.Take(2)` and `nums.Where(...)` build
their iterator and stop at `Environment.CurrentManagedThreadId`, an FCall. `s.WordCount()` builds
its `char[]` and stops at the array initialiser's `ldtoken` of a field. The `$exception` getters
reach `Monitor.TryEnter_FastPath` — a lock, which is a mutation and should refuse — or the
`AsPointer` placeholder. And `method_with_exc()` as a breakpoint condition now says **"the call
threw System.Exception"**, where netcoredbg says the condition's "result type is
System.Exception": **netcoredbg reads a thrown exception as the call's value**, recorded as a gap
against netcoredbg.

**Two rules the refusals follow now.** A field read that fails on a stack value names the field
(`Memory::describe_field`), which is what showed the largest class was `String._stringLength` on
a string the evaluation built; and that field is answered from the characters, in UTF-16 code
units (`Memory::string_field`), item 10's fact applied to our own strings.

### Array initialisers, boxes with identity, and output type inference (2026-09-23, Windows)

Three follow-ups to the heap, one re-dump. **11 rows moved, in two classes**
(`tools/triage_classes_initarray_boxes_inference.json`), 38 of 38 green. `s.WordCount()` fills
its `char[]` from the initialiser's `FieldRVA` bytes (read from the assembly file through the PE
section table) and stops where every span over an array stops, at
`MemoryMarshal.GetArrayDataReference`. `nums.Select(n => n * 2)` and `nums.OrderBy(n => n)` bind
now that the binder types a lambda body to fix a delegate's return type — statically, with the
fold's own promotion rules, never by running it — and stop with `Where` and `Take` at the iterator
constructor's `Environment.CurrentManagedThreadId`. **The box change moved nothing**: `box` now
allocates a cell with reference identity in the interpreter's heap and `unbox` points into it,
and a whole-suite re-dump in which not one row changed is the evidence that every boxing path the
corpus exercises — a `Dictionary` null check on every lookup — kept its answer.

### An array's interfaces are the runtime's, and a lambda picks its delegate (2026-09-23, Mac)

`NEXT.md` resume step 9. An SZ array implements `IList<T>`, `ICollection<T>`,
`IEnumerable<T>`, `IReadOnlyList<T>` and `IReadOnlyCollection<T>` with no `InterfaceImpl`
row anywhere -- ECMA-335 I.8.7.1 says the runtime provides them -- and its class chain is
`System.Array`'s. The binder and the interface walk now both know that
(`eval::memory::SZ_ARRAY_INTERFACES`, `sz_array_element`, `class_type_of`), so a `string[]`
reaches `Enumerable.Max<TSource>(IEnumerable<TSource>, …)` where before it was assignable to
nothing and answered "No overload for method 'Max' takes 1 arguments". Dispatch follows the
CLR's own special case: a call through one of those five on an array receiver goes to
`System.SZArrayHelper`'s generic method of the same name, instantiated at the element type
(`Array.CoreCLR.cs`, "READ THIS BEFORE YOU WORK ON THIS CLASS"), and `HEXDBG_EVAL_TRACE`
shows `Enumerable.Max` → `MaxInteger` → `SZArrayHelper.GetEnumerator`, the road the runtime
takes. Array covariance -- `IList<U>` for a base `U` of the element -- is not modelled, and
`words is IEnumerable<object>` is an *incomplete* walk (refused) rather than a false.

**Finding the overload was not enough, and the second half is two C# rules the binder
lacked.** With the receiver assignable, `words.Max(w => w.Length)` was **ambiguous** between
the ten `Max` overloads taking a selector -- `Func<T, int>`, `Func<T, int?>`, `Func<T, long>`
and on -- because a lambda fits each by arity and nothing ranked them. §12.6.4.5's clause for a
lambda now does: the lambda's return type is inferred **by typing its body** (the output type
inference machinery, never by running it), and the delegate whose return type is that type
wins, or else the one with the better conversion target (`int` over `int?`, `int` over
`long`). That leaves `Max<TSource>(…, Func<TSource, int>)` tied with `Max<TSource,
TResult>(…, Func<TSource, TResult>)` once `TResult` is inferred as `int`, which §12.6.4.3's
**more specific parameter types** breaks on the declared shapes, the ones still carrying
`!!n`. Both rules are unit-tested (`specificity`, `implicit_between`) and the whole road is
a live test, `crates/engine/tests/linq.rs`, which pins the refusal *by the wall it names*:
`Unsafe.As`, `SZArrayHelper.GetEnumerator<T>`'s first line and a JIT placeholder, not
"ambiguous" and not "No overload". The live-test helpers moved to `tests/common/mod.rs`.

**Two rows moved, both to walls the archive already names.** `words.Max(w => w.Length)`
stops at the `Unsafe.As` placeholder (the class `Delegate.Method` is in); `words.Count(w =>
w.Length < 3)`, which used to bind `MemoryExtensions.Count<T>(ReadOnlySpan<T>, T)` and fail
to infer `T` (CS0411), binds `Enumerable.Count<TSource>(…, Func<TSource, bool>)` and stops at
`RuntimeHelpers.GetMethodTable` with `nums.Count(n => n > 3)`. **Nothing else moved,
measured**: `captures-osx-arm64` re-dumped whole on this engine (2026-09-23, one date, no
stale-binary warning), 37 green as they were and one scenario re-opened on exactly those two
rows (`tools/triage_classes_array_interfaces.json`). `cargo test` **212** (209 + 2 + 1).

### Two JIT placeholders answered, and the thread id read (2026-09-24, Windows)

`EVALUATOR.md` §8, decided by the user: `Unsafe.IsNullRef` and `Unsafe.As<T>(object)` are
answered, since both are questions about a value the interpreter already holds; `AsPointer`,
`As<TFrom, TTo>(ref)` and every other placeholder are still refused. `Environment.
CurrentManagedThreadId` is answered as a named *read* of the stopped thread's
`Thread._managedThreadId`, not as an intrinsic. First the carry-in: `captures-win-x64`
re-dumped on the Mac's step-9 engine came back 38 of 38 green with nothing to triage, the
Mac's fingerprints matching here exactly.

**The first build moved nothing, and the run was green.** It answered the two methods in
`Memory::intrinsic`, whose arguments arrive with pointers followed and boxes opened, so
`IsNullRef` was asked about the string the dictionary entry held, declined, and the IL ran on
to `AsPointer` as before. Nothing re-opened, because nothing changed. What showed it was that
the rows expected to move had not moved. The answer now lives in the interpreter, on the raw
arguments (`cil::JitIntrinsic`, named by `Memory::jit_intrinsic`), and the placeholder refusal
rides on the body (`Body::placeholder`) so that it comes *after* the question is asked.

**What moved, measured by diffing the two archives value by value, and a correction to the
entry above.** The heap-stage-1 section attributes 303 `AsPointer` rows to `IsNullRef` and
10 `Unsafe.As` rows to `Delegate.Method`. Only the 19 `dictis[...]` spellings go through
`IsNullRef`. The `$exception` getters and `Delegate.Method` reach `AsPointer` through
`ObjectHandleOnStack.Create(ref T)`, which takes a raw address to hand to a QCall. That is a
correct refusal, and it is unchanged. The 10 `Unsafe.As` rows are `HasSingleTarget
(System.Delegate)`.

- **17 found-key `dictis[...]` spellings now answer** (`"four"`, `"three"`, `"one"`) and agree
  with netcoredbg on message, type and success; their old entries are stale.
- **10 `HasSingleTarget (System.Delegate)` rows answer `true`**, as netcoredbg does.
- **`dictis[5]` and `dictis[i7]`** take the program's own road: `Unsafe.NullRef<T>()` is not a
  throwing placeholder (it is `AsRef<T>((void*)0)` and runs), `IsNullRef` answers true on the
  zero pointer it leaves, and `ThrowKeyNotFoundException` stops at the `System.SR` static while
  formatting its message. Both oracles say the evaluation throws `KeyNotFoundException`. `gap`.
- **The four LINQ iterator rows** reach the thread-id read and find nothing to read: the corpus's
  main thread has no `System.Threading.Thread` object, because the runtime makes one only on the
  first `Thread.CurrentThread`, and the id the FCall returns lives in the runtime's native
  thread, which ICorDebug does not expose. Refused by name, not guessed. `gap`.
- **`words.Max(w => w.Length)`** enumerates the array through `SZArrayHelper` and reaches the
  user's lambda, where `w.Length`, a member of a lambda parameter, is not built yet. `gap`.

Seven rows in three classes (`tools/triage_classes_unsafe_threadid.json`, coverage clean),
38 of 38 green from the re-dumped archive, negative controls pass, `cargo test` **216**.

### Predicates over objects, and a placeholder the check missed (2026-09-24, Windows)

A lambda's parameter is now bound to the live value the program's own code passed it, and a
chain rooted at the parameter walks from that value the way a chain rooted at a local walks from
the frame: `people.FindIndex(p => p.Age > 40)`, `p.Name.Length`, `p.Home.City`. Six rows were
added to the Linq corpus, each with its answer also computed by the program as a local, and
they use `List<T>`'s own `Find*`/`Exists`: `Enumerable`'s operators on a `List<T>` stop at the
`TryGetSpan` fast path before any lambda is called, so they could not measure this. **Four
answer and agree with the program and with sharpdbg**; a call on a parameter
(`p.Name.StartsWith("B")`) is refused by what it is rather than as "the name 'p' does not exist".

**`p.Initial` found a placeholder the heap-stage-1 check did not recognise.** `Name[0]` is
`String.get_Chars`, whose body is `Unsafe.Add`, and `Unsafe.Add`'s IL is `typeof(T).ToString();
throw new PlatformNotSupportedException();`, not the bare `newobj; throw` the check matched
byte for byte. The interpreter ran it; the trace showed `typeof(T).ToString()` reaching
`RuntimeHelpers.GetMethodTable`, and that unrelated wall was the only thing keeping the row from
"threw PlatformNotSupportedException". The archive had one more row on the same road without
anyone knowing: `span[3]` in `collections`, which now refuses at `Unsafe.Add` by name. The rule
is now structural (`cil::opcode::throws_unconditionally`): an `[Intrinsic]` body of straight-line
code ending in `newobj; throw`, with no `ret`, branch or `leave`.

`words.Max(w => w.Length)` now calls the lambda for every element and stops at `leave`, the
exit from `MaxInteger`'s `using`; exception clauses are the next increment. 55 rows in ten
classes (`tools/triage_classes_lambda_members.json`), including the four iterator rows
re-recorded because their refusal sentence had eighteen stray spaces in it from a lost line
continuation. 38 of 38 green, `cargo test` **218**.

### Exception clauses: `leave`, `endfinally`, and the catch rule (2026-09-25, Windows)

The interpreter now runs `finally` and `fault` handlers, on a `leave` and while an exception
unwinds, and never a `catch` or filter. An exception thrown where one of those would see it,
in any live frame, is **refused** by name rather than reported as thrown, because the program
would have handled it and gone on. The clauses are not in what `ICorDebugCode::GetCode` returns,
so they are read from the method's body in the image at its RVA (`cil::header`, `engine::pe`),
and the header's code size is checked against the IL the debugger read.

**One row moved, and the whole-suite re-dump says only one.** `words.Max(w => w.Length)`
answers **7**, the value the program computed into `longestWord` and what sharpdbg answers, so
the only divergence is against netcoredbg, which cannot evaluate a lambda: 4 rows in one class
(`tools/triage_classes_exception_clauses.json`, coverage clean), `gap` on netcoredbg. The catch
rule refused nothing in the corpus: no row throws under a `catch` today. That is a statement
about the corpus, not about the rule, which the arena tests pin (`cil/tests/interpret.rs`, the
exception-clause block). 38 of 38 green from the archive; negative controls pass;
`cargo test` **232**. `difftest.stale captures-win-x64` says 422; the one entry this made stale
is the old `leave` refusal, and none are pruned from this box.

A first attempt at the dump was stopped and restarted because the interpreter was edited while
it ran; a second was killed by the host for low memory, leaving the directory half on each
engine. The archive is the third run, one engine, 04:42Z to 05:04Z.

### The exception-clauses engine on all three platforms, and the platform axis a fourth time (2026-09-25, Mac)

The Windows archive (`8cae26f`, 04:42Z–05:04Z) carried in and verified by content;
`captures-osx-arm64` re-dumped on the same commit (15:42Z–15:59Z): **38 of 38 green with
nothing to triage**, `words.Max(w => w.Length)` answering 7 on the Mac as on Windows. The
container run for `captures-linux-arm64` (clean clone, 16:01Z–16:17Z, CoreLib 10.0.12):
37 green, and `stepping` re-opened six rows on the netcoredbg-vs-hexdbg pairing. They are
the await-continuation race this file already records as `flaky` on netcoredbg
net10-vs-net9, caught on the hexdbg pairing for the first time: netcoredbg had Main's
continuation running inline on the thread that completed `DelayedAsync` (13 frames) and
hexdbg had it dispatched from the pool as its own work item (6 frames, 7 while stepped into
the lambda), each a complete stack at the same top line. The debuggee chooses, in
`RunOrScheduleAction`; a debugger only observes. `flaky`, as entries
(`tools/triage_classes_linux_exception_clauses.json`).

**The platform axis re-opened 200 rows in eight classes, every one recorded, all three
crossdiffs green.** The 19 `dictis[...]` spellings re-open for a fourth time on win-vs-osx
(70 rows) and win-vs-linux (70 rows), and for the first time one side *answers*: on Windows
(10.0.1) the 17 present-key spellings read a string, since §8 admitted `Unsafe.IsNullRef`
and `Unsafe.As<T>(object)` on 2026-09-24, and `dictis[5]`/`dictis[i7]` take the
KeyNotFound path to a refusal at `System.SR`'s static; on the Mac (10.0.11) the read of
`EqualityComparer<int>.<Default>k__BackingField` still answers a bare E_FAIL and on Linux
(10.0.12) `CORDBG_E_CLASS_NOT_LOADED`, both before the lookup runs. Finding 1 — three
platforms, three answers to one static read — stands unchanged; what changed is that its
consequence is now a whole feature: **Windows evaluates a dictionary indexer and neither
Unix box can**. `gap`, not `expected`, until item 16 measures whether the refusal belongs to
the Unix ICorDebug or to the CoreLib patch. The continuation race also shows on the platform
axis, hexdbg against itself, 30 rows on each Linux pairing (six counts and 24 per-frame
names lined up by index), `flaky`. The Mac-vs-Linux `dictis` entries from 2026-09-23 still
match, because neither Unix side moved. Tables:
`tools/triage_classes_platform_exception_clauses.json`, `..._linux.json`,
`..._osx_linux.json`; coverage clean on all three reports.

**The prune: 54 stale over the three archives, 54 pruned, 0 left**, the same 16 stale rules
left for a person. Every one was a hexdbg-pairing sentence a later engine superseded — the
four generations of `words.Max`, the 19 `dictis` placeholder entries, `Unsafe.As`, M2b's
refused property rows, the thread-id iterator rows, the output-inference pair, `Take`/`Where`,
`span[3]`, one `setBreakpoints` line. All three archives 38 green from the dump afterwards,
negative controls pass, both Unix zips re-packed with the previous ones kept by date.

One false failure on the way in, recorded because it reads like an engine bug:
`crates/engine/tests/linq.rs` panicked at an unverified breakpoint ("No symbols have been
loaded for this document yet") because the live-test helper only built the corpus when the
dll was missing, and the Mac's `Linq.dll` predated the six rows the source gained on
2026-09-24. The helper now rebuilds when the source is newer than the dll.

**Item 16, measured, and the answer is the platform.** Runtime 10.0.1 installed beside
10.0.11 in its own directory, `DOTNET_ROOT` pointing the hexdbg arm at it (the debuggee's
CoreLib path in the DAP log is 10.0.1's), and `nc-evalarraysindexers`, `nc-evaluate` and
`nc-exceptionbreakpoint` re-run: every static read still answers a bare `E_FAIL`, the run is
green against the 10.0.11 entries with nothing to triage, and hexdbg's captures on the two
runtimes differ in no leaf but ten native handle addresses. The Mac's `E_FAIL` is macOS's
ICorDebug, not the CoreLib patch; the 216 platform entries that cited item 16 are re-noted
with the measurement and keep their `gap`, because a Mac or Linux user still cannot evaluate
a dictionary indexer. The open half is why `EqualityComparer<int>` is loaded at this stop on
Windows and on neither Unix box (`CordbType::GetStaticFieldValue` → `Init` → the DAC's class
lookup, which throws `CORDBG_E_CLASS_NOT_LOADED` for an unloaded instantiation, Linux's
answer).

**And one experiment towards that half.** The same scenario re-run on the Mac with
`DOTNET_ReadyToRun=0` in the debuggee: the read answers `CORDBG_E_STATIC_VAR_NOT_AVAILABLE`
on all 19 spellings, no `E_FAIL` anywhere. In `GetStaticFieldValue2` that is the branch where
the DAC found the instantiation and its static address is null — loaded, never initialised.
Three states, then, on one read: never loaded (the Unix boxes with precompiled CoreLib code),
loaded but uninitialised (the Mac with everything JIT-compiled), loaded and initialised
(Windows). The discriminating run is the Windows box's, under the same variable; NEXT.md
item 16 says what each outcome means. Not recorded in any adjudication: a measurement,
dumped to scratch.

### A call on a lambda parameter (2026-09-25, Mac)

The binder's chain walk now starts from the value a predicate was handed instead of looking
its receiver up in the frame, so `p.IsOlderThan(30)`, `p.Age.ToString()`, `p.Name.ToString()`
and `n.ToString()` inside a lambda bind their overload and run the way a call on a local
does. **Four corpus rows answer** — 0, 1, true, 7 — each the local the program computed and
each what sharpdbg answers; netcoredbg cannot parse a lambda, so the only divergences are
against it: 32 rows on two pairings, `gap` on netcoredbg. The `StartsWith("B")` row moved
from the by-name refusal to a real wall: the call now runs as far as `CompareInfo.IsPrefix`
and stops taking the address of a field of the *literal argument*, a string the evaluation
holds as text. Measured and recorded in the entry: no `string` method with an argument
answers on a live string yet, each stopping where the same call on a local would.
`tools/triage_classes_lambda_call.json`, coverage clean, `linq` green from the archive. The
platform axis on `linq` is skewed by the corpus (the marker moved eight lines, and only the
Mac's archive is on the new corpus) rather than divergent; it is left for the Windows and
Linux re-dumps, as the archive-skew lesson above says.

### Logpoints, hit counts and `breakpointLocations`, and the day's second pair of dumps (2026-09-25, Mac)

The three cheapest rows of ROADMAP §4A, built by a worktree agent and integrated the same
evening: `hitCondition` (`N`, `== N`, `>= N`, `> N`, `< N`, `<= N`, `% N`; a hit counts only
when the condition passes; an unreadable one binds with a message and the first hit stops
with it), `logMessage` (`{expr}` through the evaluator in the top frame, a refusal rendered
in place in braces, an `output` event and no stop) and `breakpointLocations` (the span each
line would bind to, from the PDB before the module loads). **The harness cannot send either
breakpoint field yet** — `capture.py` passes `line` and `condition` only — so the coverage is
the engine's live tests (`crates/engine/tests/gates.rs`, three tests on the `Views` loop) and
vscode-smoke, now 53 checks and passing on the Mac for the first time (two portability
fixes, recorded in its README). Giving the harness the two fields is the next harness item.

Both Unix archives re-dumped whole on the merged commit: **38 green on each, nothing moved
arm-vs-arm**, `cargo test` 241. The platform axis re-opened only the thread-count race, on
netcoredbg/net9.0 this time (four threads in the Mac's second archive against three on
Windows and Linux; `flaky`, two entries files), and left the `linq` corpus skew on the two
Windows pairings for the Windows re-dump. `difftest.stale` over the three says 0.

### Hit counts and logpoints in the harness (2026-09-28, Mac)

The two fields go out now. A breakpoint entry in a scenario (initial set, `breakpoint_changes`,
`while_running`) may carry `hitCondition` and `logMessage` under their DAP names, sent only
where given; a function breakpoint may carry `hitCondition`. A scenario that sends a logpoint
anywhere records `console`: every `output` event in the `console` category (or with none,
which DAP says a client treats as `console`), in arrival order, each with `source` and
`line` when the adapter gives them. The program's own `stdout`/`stderr` are never recorded
there. Six negative controls.

**`gates`** is the scenario, on `corpus/Views` with four new markers (comments only, no line
moved): `bigadd` with `condition: i % 100 == 0` and `hitCondition: 3`, `enqueue` with
`hitCondition: 2` and the set re-sent at its first stop (a reset), a logpoint at `wrapped5`
(`{wrapped.Count}`, `{wrapped.Peek()}`, an unknown name, a `{{`/`}}` literal), and `push1` with
the unreadable `hitCondition: every other`. What each arm did:

| | bigadd | enqueue | wrapped5 | push1 |
|---|---|---|---|---|
| hexdbg | stops once, i=200 | i=2, then i=4 after the reset | writes `count=1 first=4 missing={The name 'nosuch' does not exist in the current context} {literal}`, no stop | stops, the message on the breakpoint since the set |
| sharpdbg | **never stops** | i=2, i=4 | stops (no logpoints) | **never stops, nothing said** |
| netcoredbg | ten stops, i=0 to 900 | four stops | stops | stops |

netcoredbg advertises neither capability and ignores both fields: `gap`. sharpdbg supports
`hitCondition`, and two defects fall out of it, both read in its source before being
recorded: it increments the count on *every* hit before the condition is evaluated
(`ManagedDebugger_EventHandlers.cs`: `HitCount++`, then the hit condition, then the
condition), so "the third hit with `i % 100 == 0`" becomes "the third hit, and only if
`i % 100 == 0` there" and never stops; and a hit condition it cannot parse is an
`int.TryParse` false, a breakpoint that silently never fires. Its reset on a re-send agrees
with hexdbg. Recorded as `gap` on both oracles, one `.stops` entry per pairing; the pending
wording and hexdbg's verified-at-set answer as `expected`, the known collection-view class
as `gap` on netcoredbg. 29 divergences, all adjudicated, green live and from the dump.
The two sharpdbg defects are worth filing upstream; not filed yet.

### A lambda parameter inside an argument, `_firstChar`, and the catch rule live (2026-09-28, Mac)

Three increments on the `linq` corpus, one re-dump. **`_firstChar`** (EVALUATOR.md §8 question 9,
taken): `people.FindIndex(p => p.Name.StartsWith('C'))` answers 2. **A parameter inside an
argument**: the binder asks the lambda scope (`eval::LambdaScope`, a stack of the bindings of
every lambda body being evaluated, keyed by the expression's text) before the frame, so
`p.IsOlderThan(p.Age - 1)`, `p.IsOlderThan(p.Home.City.Length * 10)`,
`ReferenceEquals(p, youngest)`, `words[p.Name.Length - 2]` and a nested lambda reading the
outer parameter (`people.TrueForAll(q => q.Age <= p.Age)`, `people.Exists(q => q.Age > p.Age
+ 10)`) all answer, each the program's own local and sharpdbg's answer. `ReferenceEquals` also
needed a reference to reach an `object` parameter, which `base_type_names` never listed
(`hierarchy` stops short of `System.Object`); the whole suite re-dumped green on it.
**The catch rule, live for the first time**: `Person.AgePer(0)` divides inside its own
`try`/`catch` and `Person.Apply(p => p.Age / (p.Age - 27))` calls a lambda there; hexdbg refuses
both by name ("the program would have handled this", "the lambda failed inside a try block"),
where the oracles run the handler and answer -1 -- `gap` on hexdbg, and the rule doing what it
is for. A lambda under a *CoreLib* catch (`toSort.Sort(...)`, `ArraySortHelper`'s) is still not
reached: `List<T>.Sort` stops at `RuntimeHelpers.GetMethodTable` first.

`linq`: 142 divergences on the sharpdbg pairing and 123 on hexdbg's, in nine classes, all
recorded; 39 of 39 green from the archive. The locals list reordered (the new program lambdas
capture `youngest`, `words`, `people` and `nums`, so the compiler hoists them into a closure),
which re-opened the collection-view and paging-hint classes at new paths under their old notes.
Found on the way and left as they are: **a static call on a BCL type name** (`string.X`,
`object.X`, `System.Array.Sort`) is not bound at all ("The name 'string' does not exist"), which
is why the identity row is spelt `ReferenceEquals(...)` unqualified; and
`StartsWith(p.Home.City)`, with a live argument, now stops at
`RuntimeHelpers.IsReferenceOrContainsReferences<T>` rather than at a bare `E_INVALIDARG`.

### Three HRESULTs for one refusal, the pre-initialised comparer, and `$returnValue` (2026-10-04, Windows)

The Windows half of the day: `captures-win-x64` re-dumped whole on the engine the Mac left
(`465b3a6`), both Unix zips unpacked, the platform axis run twice, the prune done, then two
features and a second re-dump.

**What the Windows run measured.** Four new rows, three scenarios, four classes, two of them
not what `NEXT.md`'s box predicted. (1) `comparer` at `before`: on Windows
`EqualityComparer<int>.Default` is initialised before the program has touched it (item 16b's
finding, now on a corpus row), so `dict[2]`, `dict[4]`, `ContainsKey(3)` and `ContainsKey(9)`
answer and agree with both oracles where the Mac and Linux refuse at the comparer static, and
the missing key `dict[7]` stops at `System.SR.s_usingResourceKeys` as it does at `after` on every
platform; `gap` on hexdbg, the dictis precedent. (2) `usings`' `TimeSpan.MaxValue.Ticks` refuses
with **`CORDBG_E_STATIC_VAR_NOT_AVAILABLE`**, not the predicted `CLASS_NOT_LOADED`: the type is
loaded on Windows before anything touches it (CoreLib's ReadyToRun image) but its initializer
has not run, so the statics have no storage. That is three HRESULTs for one refusal -- Windows
*loaded, uninitialised*; Linux *not loaded*; the Mac a bare `E_FAIL` -- and the sentence says
what each licenses (EVALUATOR.md §8 question 3). It also answers the box's optional question:
`TimeSpan.MaxValue` is pre-loaded here, not pre-initialised. (3) sharpdbg's `DateTime` summary
in this box's culture, an ordinary space before `PM` where macOS's ICU writes a narrow no-break
space (U+202F) and the Linux container's invariant culture writes `12/31/9999 23:59:59`. (4)
sharpdbg's synthetic async-caller frame absent once at `asynciter`'s pool-thread stop (7 frames
against netcoredbg's 5), the Windows sibling of the Linux 6-vs-7 entry, `flaky`.

**The platform axis**, win first: 23 rows against the Mac, 56 against Linux, five classes each
-- the three above, the two `nc-evaluate` nested-static rows re-opened because `8da90f7`
reworded the refusal on both sides (recorded again, the old pair pruned), and on the Linux axis
the async continuation race on the sharpdbg arm in `stepping` (Windows caught the inline
branch, 14 frames; Linux the dispatched one, 7; 36 rows, `flaky`, value-keyed). Both green.
Then `difftest.stale` over the three archives on one engine for the first time since 09-25:
**24 stale** (14 `linq` from the 09-28 corpus move, 6 `stepping` of a superseded Linux shape,
4 `nc-evaluate` of the old refusal wording), pruned; the three archives re-diffed green from
their dumps, 41 of 41 each. Stale *rules* are reported and left for a person, as designed.

**Double and float layout.** The Mac found `double.MaxValue` rendering as 309 digits.
`values::float_text` now lays the shortest round-trip digits out as CoreLib's
`Number.FormatGeneral` does (scientific when the point would sit past `max(digits, 17)`
places for a double, 9 for a float, or more than three zeros after it; the exponent signed
and at least two digits). Measured against the runtime itself -- a `dotnet run` probe of 42
values on .NET 10 -- and against Roslyn's text for every float and double constant in
`crates/engine/tests/corpus/primitives-roslyn.jsonl`: that test compared floats as numbers
until today ("Roslyn writes 1E+300 where Rust writes the digits") and compares them as text
since, which is the test that failed before and passes after. No recorded scenario row moved,
because no corpus value crosses the thresholds; the usings `area` row (netcoredbg's fifteen
digits) stands.

**`$returnValue`.** On a `StepComplete` with `STEP_RETURN` the engine decodes the caller's IL,
tries every `call`/`callvirt` nearest the IP first through
`ICorDebugILFrame3::GetReturnValueForILOffset`, and keeps the first the runtime confirms --
the runtime refuses any call whose return address is not the current native offset, so nothing
is guessed. The value is listed first in `Locals` on the frame the step landed on and resolves
in `evaluate` like a local (`FrameInfo::pseudo`, shared with `$exception`, which therefore
evaluates too). `void` and struct returns are the runtime's refusal and show nothing.
`crates/engine/tests/stepping.rs` asserts the source's values on four step-outs (5, 8, 8, 12);
`stepping.json` asks `$returnValue` on the same four breakpoints. **Neither oracle reports a
return value** -- netcoredbg and sharpdbg have no code path for it -- so the harness can only
record hexdbg's rows as a gap on the oracles and the engine test is where the values are
checked. The re-dump on the new engine: 40 green, `stepping` re-opened its 20 new evaluate rows in two classes (netcoredbg `CS1056: Unexpected character '$'`; sharpdbg's error-as-result), both `gap`; 41 of 41 green from the dump. **A harness limit, found by this feature:** `capture.py` evaluates at breakpoint stops only, never at a step landing, so a value that exists only after a step cannot reach the archive. Evaluating at step landings is the next harness item.

### `$returnValue` reaches the harness: expressions at step landings (2026-10-19, linux-x64)

The limit above, closed. A step landing evaluates the scenario's `landing_evaluate` list
(the Stepping section above has the shape and why it is opt-in rather than the breakpoint's
`evaluate` reused). `stepping.json` opts its four `$returnValue` breakpoints in, so every
landing of those scripts asks the name, and **hexdbg's step-out landings capture `5` out of
`Add(2, 3)` (`$returnValue * 2` is `10`), `8` out of the `box.Value` getter, `8` out of
`Local(4)` and `12` out of `twice(6)`**, all `int` -- the values `tests/stepping.rs` asserts.
At every landing that is not a step out (the step in, and the step over the opening brace
onto the first statement) hexdbg says the name does not exist, including the step in at
`read_property` that follows `call_add`'s step out: the value does not linger.

67 new rows, three classes, all `gap`: on the sharpdbg pairing (39) neither oracle has the
name at any landing (netcoredbg `CS1056`, sharpdbg's error-as-result, the same two refusals
the breakpoint rows record); on the hexdbg pairing, the non-step-out landings (8) and the
step-out values (20), each against netcoredbg's lexer. The .NET 9 arm agrees with .NET 10
row for row. The 10-04 notes on the breakpoint rows were re-worded to point at the landing
rows (a note is not part of a fingerprint). **Non-opted scenarios are byte-identical**:
`basics`, `nc-stepping` and `nc-asyncstepping` dumped before and after, 12 arm captures
identical (one sharpdbg `nc-asyncstepping` capture differed in the first after-run by the
async-void landing race, and was identical in a second). The archives on the other three
machines do not carry the landing rows yet, so a crossdiff against them is skew until each
re-dumps.

### Func-eval's first slice: the setting, and statics offered on request (2026-10-19, linux-x64)

The user decided the func-eval question (EVALUATOR.md §8 question 3): code may run in the
debuggee under a setting, `onRequest` by default, where an implicit read never runs any and
a value that needs it is a DAP lazy node -- the client's `variables` request on it, or a
Debug Console (`repl`) evaluation, is the request. The first consumer is a static whose type
initializer has not run, forced the oracles' way (`NewParameterizedObjectNoConstructor`, then
`GC.SuppressFinalize`). The harness asks every `evaluate` row in context `watch` and walks the
tree, so under the default it sees the offers, and runs one only where its tree walk expands
a lazy row (none did here: the rows sat below the walk's depth).

**The whole suite, from this box, on the new engine** (the arm in `onRequest`, sent
explicitly): 34 of 41 green with nothing to triage. 110 rows moved in six scenarios, four
classes, one note each, checked mechanically before recording (every `.type` row taken by
value `''` is the sibling of a lazy `.result`):

- **A lazy `evaluate` offer for a static read that failed** (66; `comparer` 12,
  `nc-evalarraysindexers` 50, `nc-evaluate` 4): `EqualityComparer<int>.Default` under a
  `Dictionary` indexer or `ContainsKey`, `System.SR` under a missing key's message,
  `test_nested_3`. hexdbg answers success with an empty type and `<not evaluated: this may
  need the type initializer of 'T' to run first; expand to run it>`; the oracles answer.
  `expected`: not running code on an implicit read is the mode's contract.
- **The doubt offered** (18, `nc-evaluate`): statics that *read* 0 in types whose initializer
  has not run, the `5`/`3`/`253` class recorded as a `gap` on hexdbg's raw storage since
  09-04, now `<reads 0, but the type initializer of 'T' may not have run yet; expand to run it>`.
  `expected`, same contract.
- **A lazy property row** (22; `nc-evaluate` 10, `nc-exceptionbreakpoint` 6,
  `nc-nojmcexceptionbreakpoint` 6): a getter, interpreted, reaching a refused static --
  `$exception.Message` reaching `System.SR`, a delegate's `Target` reaching `IntPtr.Zero`.
  `expected`. (Measured in `tests/funceval.rs`: once `IntPtr`'s class initialization has run,
  `IntPtr.Zero` reads 0, so even that offer is not empty.)
- **`usings`' `TimeSpan.MaxValue.Ticks`** (4): netcoredbg cannot resolve the using-imported
  name at all; hexdbg offers. `gap` on netcoredbg, as the row's earlier entries were.

The entries carry no HRESULT, so they should hold on the Mac and Windows when those archives
are re-dumped; the *old* entries keyed on hexdbg's refusal text become stale there and then,
for `difftest.stale` over all three archives to prune, not before. A live re-run of the six
and `basics` afterwards: all green; then the whole suite again on the committed engine (`7903b3e`): 40 of 41 green, `asynciter` once showing netcoredbg/net9.0 evaluate timeouts under the box's load and green on its re-run. The seventh scenario with rows, **`nc-nojmcasyncstepping`,
is not this change**: 54 rows between netcoredbg and sharpdbg only (where an async step
lands, frame lines, a step that exits), the same in two runs, no hexdbg value among them --
the first linux-x64 run of that scenario, recorded by the platform's own pass (54 rows,
`gap` on sharpdbg, its `[DebuggerStepThrough]` class in this platform's shape).

**Measured along the way** (EVALUATOR.md has the detail): other threads are frozen during an
evaluation because hexdbg freezes them -- a worker counting once a millisecond went 1 -> 1
across a 300 ms initializer frozen, 2 -> 269 with the freeze off; a gentle `Abort` does not end
a type initializer (a safe abort is deferred inside a `.cctor`) and `RudeAbort` does, about a
second later; a breakpoint inside an initializer the debugger runs is skipped, as both oracles
skip it. vscode-smoke has a fifth session for it, 88/88.

### hexdbg in `funcEval: always`, an arm of its own (2026-10-19, linux-x64)

The arm the section above asked for: `hexdbg-always/net10.0`, beside `hexdbg/net10.0`
(`onRequest`, unchanged), named for its mode so that its judgements are its own (see Arms).
**Where it runs: the six scenarios the mode reaches** -- `comparer`, `usings`, `nc-evaluate`,
`nc-evalarraysindexers`, `nc-exceptionbreakpoint`, `nc-nojmcexceptionbreakpoint`.
`tools/func_eval_reach.py` ran hexdbg alone in `always` over all 41 and diffed it against the
default arm in `captures-linux-x64` (dumped on the same engine an hour before): rows in those
six, and in `graphs`, `stepping` and `threads`, which a second run showed are not the mode
(the raw bytes of an exception's `_stackTrace`, the await-continuation frame split, and
nothing). In the other 32 the arm's capture is the default arm's, so it would only duplicate
every judgement for no information, at roughly 4 s of hexdbg per scenario plus a re-triage of
each class whenever one moves. The price is that a scenario the mode starts to reach is not
covered until someone looks: **re-run `func_eval_reach.py` when func-eval grows** (getters and
calls, EVALUATOR.md section 8 question 10, will reach the `$exception` property rows first)
and add the arm where rows appear.

**The default arm is untouched**: 23 of its 24 captures in the six were byte-identical to the
archive's, and `nc-evaluate`'s differed only in the ten `_methodPtr` native pointers that move
on every run, in every arm.

**What `always` measured.** 122 rows the `onRequest` arm diverges on are agreement under
`always` (117 of them with both oracles): `comparer` 8 (`dict[2]`, `dict[4]`,
`ContainsKey` at both stops, once `EqualityComparer<int>`'s initializer runs), `nc-evaluate`
68 (every nested and parent/child static the oracles answer 5, 3, 253, 353, 401, 301 for;
`static_property_i2` 7 and 6; `member1.Calc2()` 6; a delegate's `Target`),
`nc-evalarraysindexers` 46 (the `dictis[...]` spellings, `indexAsString[1|3|4, str[k]]`); and
`usings`' `TimeSpan.MaxValue.Ticks` answers 9223372036854775807, sharpdbg's value. That is
the first slice's value in numbers: running a type initializer the oracles' way gets the
oracles' answer.

**Triage: 3,049 entries, 104 notes, no inheritance.** Most of the arm's rows are answered word
for word as the default arm answers them. They are recorded again under the always pairing,
one class per note of the onRequest pairing, keeping its verdict and saying why the first
slice -- which runs type initializers and nothing else -- cannot reach that class (a
setBreakpoints answer, a rendering choice, a binder refusal, a call the second slice would
make, netcoredbg's own behaviour). Inheriting the default arm's non-blessing verdicts was
drafted and dropped: it would have judged, without anyone looking, exactly the row this arm
exists to find -- one `always` should have moved and did not -- and `decimal.One` below is
such a row. The rows the mode moved are classes of their own:

- **Refused at a call the second slice would make** (`gap` on hexdbg): the missing key's
  `KeyNotFoundException` message takes a lock, `Monitor.TryEnter_FastPath` (`comparer`
  `dict[7]`, the lookups of absent keys, `$exception.Message` in both exception scenarios);
  `RuntimeHelpers.TryGetHashCode` (`dictmims[...]`); `Interop.Globalization.CompareString`
  (`slist[str[2]]`).
- **A binder or tree answer now reached** (`gap` on netcoredbg): CS0176 for
  `MethodCallTest2.member1.Calc1()` and CS1503 for `dictis[str[4]]` where netcoredbg says
  `0xADDR`; the delegate `Target` row hexdbg offers to expand. `cl.cl`'s value, `expected`
  as the binder rule it rides on.
- **Three suspected engine bugs**, recorded as `gap` on hexdbg and reported rather than fixed
  here. (1) **`decimal.One` is never initialised**: `mcTest3.Calc1(1.0M)` answers 1.0 in both
  modes where both oracles answer 2.0; `decimal.One` reads 0 in `always` and is not offered in
  `onRequest`, although `System.Decimal` declares a `.cctor` (reflection on 10.0.13) and
  `HEXDBG_TRACE` shows no func-eval at all -- the struct-typed static's default is not noted, or
  is dropped before the initializer runs. (2) **A string-keyed lookup of a present key answers a
  throw**: `dictsi[str[2]]` "threw IndexOutOfRangeException", `indexAsString[2|5|6, str[k]]`
  reach the KeyNotFoundException path, where the same lookups for other keys agree with both
  oracles. (3) **`str[2 + 2]`** (the program's own string) is refused as "a string this
  evaluation built", the literal-key sentence, while `str[4]` answers. **All three were
  engine bugs and are fixed** (the next section).

The six live, twice, green; then the whole suite with the arm, 26 minutes on this box: 40 of 41
green, `stepping` showing the recorded await-continuation race on the base arm and green on
its re-run. `test_diffing` 177 -> 202: the name and the launch argument per mode, two arms
under one name refused, a judgement under either pairing never covering the other, the dump
file and `_meta.json`, and an archive without the arm through `--from-dump`, `stale` and
`crossdiff`.

### The always arm's three bugs, fixed (2026-10-19, evening, linux-x64)

Each was an engine bug the mode exposed, not the mode, and each is fixed as its class
(`hexdbg/EVALUATOR.md` section 8 question 3, "Three bugs the always arm found";
`crates/engine/tests/funceval_found.rs` holds them at these very stops):

1. **`decimal.One`**: a struct-typed static arrives as a reference to its box, and the
   default test judged the reference, so the zero storage was never noted. Fixed, and the
   class with it: under `onRequest` a value computed from a static in that doubt is offered
   at any depth, not only at the chain's root.
2. **`dictsi[str[2]]`**: `conv.u8` sign-extended the `uint` hash in `HashHelpers.FastMod`, so
   the keys whose hash has bit 31 set ("two", "five", "six") fell outside the bucket array or
   on the wrong chain. Not `str` being null: the initializer had run.
3. **`dictsi[str[2 + 2]]`**: the binder rebuilt the program's string as text of its own.

**Measured, the six scenarios then the whole suite (19:10Z-19:37Z, 26 min): 40 of 41 green,
`stepping` the recorded await-continuation race on the netcoredbg/net10.0 arm, green on its
re-run.** Nothing outside `nc-evaluate` and `nc-evalarraysindexers` moved (`graphs` and
`stepping` differ from the archive only in the `_stackTrace` bytes and the frame split that
move every run). **Rows that now agree with all three oracle arms, under `always`: 61** --
`nc-evaluate` 1 (`mcTest3.Calc1(1.0M)`, 2.0), `nc-evalarraysindexers` 60 (15 expressions:
`dictsi[str[2]]` in six spellings, `dictsi[str[2 + 2]]` in six, `indexAsString[2|5|6,
str[k]]`). Their old `gap` entries are stale and stay until the prune. Three new classes:

- **The doubt offered at any depth** (`nc-evaluate`, 12 rows, `onRequest` pairing,
  `expected`): rows the arm used to answer silently wrong -- `static_property_i2` 2 for 7
  and 6, `this_static_i` 0 for 3, `nested_static_i` 0 for 253, `static_i_f_child/parent` 0
  for 401/301, `st.field_i1` 0 for 8, `cl.cl`, `cl.st`, and `mcTest3.Calc1(1.0M)` 1.0 for
  2.0 -- now offered with what they read.
- **A refusal grown by the root's doubt, offered** (`nc-evalarraysindexers` 74 rows, the
  35 `str[...]` expressions, and `nc-evaluate`'s `cl.field_d1`, 2; `onRequest` pairing,
  `expected`): the item-11 null-reference sentence, whose "will not run a type initializer"
  is false in this mode, becomes the lazy offer a refused static gets.
- **`slist[str[2 + 2]]` refused at `CompareString`** (8 rows, always pairing, `gap` on
  hexdbg): the true reason now, the class `slist[str[2]]` records.

### Func-eval's second slice: calls made in the program, and replayed (2026-10-19, night, linux-x64)

EVALUATOR.md section 8 question 10, steps 1 and 2: a call the interpreter cannot make itself
-- a JIT placeholder, a method with no IL body -- is recorded, made in the debuggee as a
func-eval, kept in a per-request memo by ordinal, and the evaluation replayed; the replay's
n-th call is answered from the memo, refused if it is not the same call. The setting governs
it as it governs the first slice: `never` the old sentences, `onRequest` a lazy offer naming
the call, `always` made.

**Counted before building** (`tools/survey_evaluator_gaps.py --walls`, new; on
`captures-linux-x64` as re-dumped at 19:59Z): the default arm's answers named a placeholder in
310 rows and a method with no IL body in 89; the always arm's, 278 and 120. 297 of the 310 are
placeholders with a managed pointer in or out (`Unsafe.AsPointer` alone is 286), which no
func-eval can stand in for -- the count that changed the plan (EVALUATOR.md has it).

**The whole suite on `bdfe03c`** (20:15Z-20:41Z, to a scratch dump): 31 of 41 green; ten
scenarios moved, recorded class by class, one note per pairing:

- **An evaluate offer for a call** (onRequest pairing, `expected`; `linq` 16 expressions,
  `graphs`' `error.GetType().Name`, `nc-evalarraysindexers`' `dictmsmi[...]`,
  `nc-evaluate`'s `TestTimeOut()`): `<not evaluated: this needs a call to 'X' run in the
  program; expand to run it>`, success with an empty type, where the row was a refusal. The
  mode's contract: an implicit read never runs a call.
- **`Exception.Data` offered as a lazy row** (onRequest, `expected`; `graphs` and both
  exception scenarios); **its expansion, and the always arm's row, end at the getter's store**
  (`_data ??= ...`, which the interpreter refuses: `gap` on hexdbg; the call it needed,
  `IsImmutableAgileException`, is made and buys nothing -- a getter made whole is step 3's).
- **A placeholder refused by name, saying why it is not made instead** (both pairings, `gap`
  on hexdbg; 284 + 285 rows): `Unsafe.AsPointer` (a managed-pointer argument),
  `Unsafe.Add` and `GetArrayDataReference` (a byref return).
- **`Monitor.TryEnter_FastPath` refused by name** (both pairings, `gap`): a lock made alone
  stays held if the interpretation stops before the release.
- **always only**: `dictmsmi[myStrings[k]].i` stops at the `MyInt` struct result after
  `TryGetHashCode` is made (`gap`); `TestTimeOut()`'s `SleepInternal` is aborted at
  `funcEvalTimeoutMs`, as netcoredbg's evaluation times out (`expected`).

`stepping` showed the recorded await-continuation race (netcoredbg dispatched, 5 frames) and
was green on its re-run.

**Where the always arm runs now.** `tools/func_eval_reach.py` over all 41 against that dump:
rows in `comparer`, `usings`, `nc-evaluate`, `nc-evalarraysindexers`, both exception
scenarios (the six), **and `graphs` and `linq`**, where the mode is now real
(`GetMethodTable` made and the `MethodTable*` then read; `IndexOf` answered;
`CurrentManagedThreadId` made and the LINQ iterator then a built intermediate) -- plus
`stepping`, the race. Both carry `hexdbg-always/net10.0` from this commit; their 63 and 175
always rows were recorded with no inheritance, the word-for-word ones under the onRequest
note they match (reusing the first always triage's wording where that note had one) plus why
the mode cannot move them, the moved ones as four classes of their own: IndexOf answered
(`gap` on netcoredbg), the `MethodTable*` wall, the built iterator, and the refused-by-name
placeholders (`gap` on hexdbg).

**Rows that now agree with the oracles**, per scenario and arm, against the archive: under
`always`, **`nc-evalarraysindexers` 48** -- `slist[str[k]]` in all twelve spellings,
`CompareString` made with the program's strings pinned, agreeing with all three oracle arms;
`linq`'s `IndexOf` (4 rows) agrees with sharpdbg, netcoredbg cannot evaluate it. Under
`onRequest`, nothing agrees by value -- an offer is not an answer -- although some `.success`
and `.message` rows now match an oracle's shape (`graphs` 2, `linq` 10, `nc-evalarraysindexers`
12 against both; counted here so nobody mistakes them for answers). The old entries of the
rows that moved are stale, left for the prune.

**Then the whole suite once, on the triaged commit with the two new arms** (`cef9494`,
21:10Z-21:36Z, 26 min, to a scratch dump): **41 of 41 green**. `test_diffing` 202, all pass;
vscode-smoke 90/90 (session 5 now offers and makes a P/Invoke through VS Code).

### Func-eval's second slice, step 3: escalation (2026-10-19, late night, linux-x64)

EVALUATOR.md section 8 question 10 ("Built ... step 3"): when the interpreter refuses at a call
it cannot make, the nearest enclosing interpreted call whose receiver and arguments are all the
program's own values is made in the program instead (a class `newobj` as
`NewParameterizedObject`), and the replay answers that frame at its entry. A call the
interpreter has *proved* writes to the program is refused by name instead, under `always` and
`onRequest` alike -- the user's question, not yet answered. `Debugger.NotifyOfCrossThreadDependency`
is refused where the interpreter reaches it, and aborts a made call that raises it.

**Counted before building** (`tools/survey_evaluator_gaps.py --walls`, extended with step 3's
walls: the store, the unmanaged pointer, the allocation, the catch rule, the two outright
refusals, the offers; on `captures-linux-x64` re-dumped at 22:06Z on `d04430b`): the two
outright refusals the design named answer **0** rows; the walls escalation reaches, 404 rows in
the always arm and 357 in the default arm (EVALUATOR.md has the breakdown).

**Eleven scenarios moved** (whole suite on `0805516`, 22:49Z-23:14Z, then the eleven again on
`eafaba2`, the call budget raised, and on `635dee5`), recorded class by class, each arm's rows its own:

- **An offer for the escalated call** (onRequest, `expected`; 111 rows: `TargetSite` in both
  exception scenarios, `Delegate.Method` in `nc-evaluate`, the user's `WordCount` and
  `TwoDimInt.get_Item`, `String.get_Chars` inside a lambda, the catching `AgePer`,
  `TestVoidReturn()`): `<not evaluated: this needs a call to 'X' run in the program; expand to
  run it>`, naming the nearest enclosing call, not the leaf.
- **A call proved to write, refused by name** (always, `gap`; 215 rows: `Data`, `TargetSite`,
  `Source`, `Delegate.Method`): `'X' writes to the program (a store to 'F'), so it is not run in
  the program in the evaluation's place: ...not decided`. The oracles mutate the object
  (netcoredbg#238). The `Dictionary.Keys`/`Values` rows in `views` and `basics` read the same
  and sit under the scenario's collection-view rules.
- **A refusal that now names the call it was reached from** (both arms, `gap`; 23 + 19 rows):
  `...; and 'X', the call it was reached from, cannot be made in the program in its place:
  <why>` -- a string literal argument, a struct copy, a struct receiver held in place, a
  lambda, a byref return.
- **A throw reached by escalation** (always, `gap`; 12 rows): `KeyNotFoundException`,
  `IndexOutOfRangeException`, the oracles' value in hexdbg's refusal transport (section 8
  question 4).
- **The Type-identity wall** (always, `linq`, `gap`; 9 rows): `GetType()` made whole, then
  compared with a `typeof` the interpreter holds as a handle.
- **The void operand** (`1 + TestVoidReturn()`, both arms, `gap` on hexdbg): offered, or
  made (it prints) and only then refused; netcoredbg's CS0019 runs nothing.
- **Lambdas answered** (always, `linq`, `gap` on netcoredbg; 8 rows): agreeing with sharpdbg.
- **A listing's later rows offered too** (onRequest, `expected`; 216 rows, after `635dee5`):
  one call is recorded a round, and the rows after the first now name theirs (the
  `StackTrace` constructor, `GetExceptionMethodFromStackTrace` for `Source`, the `SR` property
  for `Message`) instead of showing the raw wall. The harness expands a lazy row
  (`variables_depth`), and that expansion is the request: the stack trace's text (`expected`),
  or for `Source` the writing-call refusal (`gap`).

**Where the always arm runs now.** `tools/func_eval_reach.py` over all 41 against the
`0805516` dump: rows in the eight scenarios that already carry it and in
**`nc-extensionmethods`** (`s.WordCount(...)`, 18 rows), which carries it from this commit; its
14 word-for-word rows were recorded with no inheritance, each with why the mode cannot move it
(not an evaluation, a collection view, a binder refusal) and the onRequest note.

**Rows that now agree with both oracles**, against the 22:06Z archive, under `always`:
**258** -- `nc-nojmcexceptionbreakpoint` 132 and `nc-exceptionbreakpoint` 68 (`$exception`'s
`StackTrace`, `SerializationStackTraceString`, `Message`), `nc-extensionmethods` 36 (`WordCount`,
against the default arm, the always arm being new), `graphs` 12 (the two stack-trace rows on
both exception values, `error.GetType().Name`), `linq` 8 (`nums.Contains(9)`,
`youngest.AgePer(0)`), `nc-evaluate` 2 (`TestVoidReturn()`). Against one oracle more: 338 with
netcoredbg, 230 with sharpdbg. Under `onRequest` nothing agrees by value -- an offer is not an
answer -- though 34 and 38 `.success`/`.message` rows now match an oracle's shape. The old
entries of the rows that moved are stale, left for the prune.

**Then the whole suite once, on the triaged commit** (`7138a58`, 00:25Z-00:50Z on 2026-10-20,
25 min, to a scratch dump): **41 of 41 green**. `test_diffing` 202, all pass; vscode-smoke
**92/92** (session 5 now offers an escalated call through VS Code and expands it to 40). The
walls survey on that dump: the always arm's answers name 217 writing calls refused by name and
25 refusals saying why no enclosing call could be made; the default arm's, 406 offers and 54
writing calls (`Dictionary.Keys`, `Source`'s expansion). No raw placeholder or no-IL wall is left
in either arm's answers.

### Func-eval's second slice, step 4: rendering (2026-10-20, linux-x64)

EVALUATOR.md section 8 question 10 ("Built ... step 4"): a value's presentation that needs
program code -- a `ToString()` override, a `[DebuggerDisplay]` member with a body, a
`[DebuggerTypeProxy]`, an exception's `Message` in `exceptionInfo` -- is interpreted first,
and a call is made only where that refuses (escalation), under the setting: `never` as before
byte for byte, `onRequest` offers the row by name (a lazy node; its expansion makes the
call), `always` makes it in the listing's own replay. A `ToString` is a user-visible override
only (not `Object`'s or `ValueType`'s, never an exception's), after any `[DebuggerDisplay]`,
shown in braces as Visual Studio shows one (`{12}`; sharpdbg shows `12`). A proxy applies to
a class with no collection view ahead of it; made, the expansion is its public members then
`Raw View`; offered, the raw members and a lazy `Proxy View` row. A call proved to write is
refused by name in the value's place. Past the request's 64 calls every row still waiting is
offered by name.

**Counted before building** (`tools/survey_evaluator_gaps.py --rendering`, new: rows shown
`{Ns.Type}` where sharpdbg summarises, by type, and `exceptionInfo` messages, on
`captures-linux-x64` re-dumped at 01:27Z on the step 3 engine): default arm 39 values, 58
exception values, 15 messages; always arm 11, 58, 15. After, on the step 4 dump: default arm
17 values (structs whose override cannot be made, dictionary items, spans), the 58
exception values deliberately unchanged, 15 messages unchanged (an implicit read); 16
`ToString`s shown, 15 presentations offered; always arm 11 values (its scenarios), 0 messages.

**The whole suite on `26ab18d`** (to a scratch dump), then the moved scenarios re-dumped with
the always arm where it was added: seven scenarios moved, recorded class by class:

- **A presentation that needs a call, offered** (onRequest, `expected`; 8 rows: `display`'s
  `called` -- `{Describe()}` is `$"called {Value}"`, which reaches the interpolation handler --
  and `shapes`' `person`, a record's `ToString` reaching `StringBuilder`): value, result, the
  lazy row's one child, no `namedVariables`.
- **A type proxy offered as `Proxy View`** (onRequest, `expected`; 33 rows: `members`'
  five proxied locals, `shapes`' `bag`, `views`' `LinkedList`, `SortedDictionary`,
  `SortedSet` and the same objects reached through their own fields): the children summary
  gains the row, `namedVariables` is no longer promised.
- **A `ToString` override interpreted** (onRequest, `gap` on netcoredbg; 44 rows,
  `nc-variables`' `TestImplicitCast*`, values and set read-backs): `{12}`, nothing run in the
  program.
- **A `[DebuggerDisplay]` member interpreted** (onRequest, `gap` on netcoredbg; 20 rows):
  `display`'s `{Sum}` 42, `Lazy<int>`'s display, CoreLib's `Count = {Count}` on the three
  tree-backed collections (the views table does not have them).
- **`exceptionInfo`'s message from `Message`** (always, `gap` on netcoredbg; 42 rows in the two
  exception scenarios): `new Exception()`'s "Exception of type 'System.Exception' was
  thrown.", the `SR` property made; sharpdbg's answer, netcoredbg reads `_message`.
- **The always arm in `display`, `members`, `shapes`, `views`** (new there, 158 rows, no
  inheritance): its moved rows as three classes, all `gap` on netcoredbg -- display members
  interpreted or made (10; `called` made, `"called 5"`, quoted since the fragment has no
  `,nq`), a record's `ToString` made (2, `{Person { First = Ada, ... }}`), proxies made (18:
  `Count`/`First`, `Doubled`, `Sum`, `LazyDebugView`'s members, `Bag`'s `Total`,
  `ICollectionDebugView`'s `Items` -- an array the proxy's getter builds in the program --
  then `Raw View`; `angry`'s constructor throws: the raw member and a `Proxy View` row saying
  so). The 128 word-for-word rows under the onRequest note they match, each group read, plus
  why the mode cannot move it (a view reads fields, a display reads fields, a setBreakpoints
  answer, browsability is metadata, a literal key is step 5's `NewString`, a shape of the
  expansion).

**Where the always arm runs now.** `tools/func_eval_reach.py` over all 41 against the step 4
dump: rows in the nine scenarios that carry it, `stepping` (the await-continuation race), and
**`display`, `members`, `shapes`, `views`**, which carry it from this commit (thirteen
scenarios).

**Rows that now agree with an oracle that did not**, by path, against the 01:27Z archive:
under `always` **91**, all with sharpdbg (`views` 40, `members` 18,
`nc-nojmcexceptionbreakpoint` 16, `nc-exceptionbreakpoint` 13, `shapes` 3, `display` 1);
under `onRequest` **6** (`views` 5, `display` 1), with sharpdbg. None with netcoredbg, which
renders none of these. The `ToString` rows differ from sharpdbg by the braces only.

**Then the whole suite once, on the triaged commit** (`f37466b`, 02:16Z-02:42Z, 26 min, to a
scratch dump): **41 of 41 green**. `test_diffing` 202, all pass; vscode-smoke **97/97**
(session 5 now offers a `ToString` and a proxy through VS Code, and expands both).

### Func-eval's second slice, step 5: writes, and struct values for made calls (2026-10-20, linux-x64)

EVALUATOR.md section 8 question 10 ("Built ... step 5"): a `setVariable`/`setExpression` is the
user's own write, so what it needs run in the program -- a property's `set` accessor, a new
string (`NewStringWithLength`) -- runs under `onRequest` and `always`, never under `never` (the
old refusal, word for word); the response is the read-back. A string the interpretation built
is made in the program for, and only with, a call that takes it (so under exactly the modes
that make the call). A struct the program holds in place is passed to a made call as its live
value; a struct copy the interpretation holds is boxed first -- for a method with an IL body
only (below). So a struct's `ToString`, its `[DebuggerTypeProxy]` and a call on a struct
receiver are offered under `onRequest` and made under `always`.

**Counted before building** (`tools/survey_evaluator_gaps.py --writes`, new: set rows by why
they were refused, and refusals naming an argument no call could be handed, per hexdbg arm, on
`captures-linux-x64` as dumped 02:46Z on the step 4 engine): default arm 21 sets refused for a
new string (`basics` 3, `nc-generic` 16, `nc-variables` 2), 0 for a setter, 160 succeeded; 22
refusals naming a built string or a struct in place; always arm 26 (built strings, struct
copies). After, on the final dump: 0 and 0 refused for a string or a setter, **181** sets
succeed, the 298 refusals of the language unchanged; 0 argument refusals in either arm.

**The first whole-suite run found an engine bug** (`b925546`, 04:04Z-04:28Z): 40 of 41 green,
`nc-evaluate`'s always arm losing its last stops -- the debuggee exited while a delegate's
`Method` was expanded. The box had let a `RuntimeMethodHandleInternal` copy reach an FCall
(`GetMethodTable`, which answered garbage when handed a box) and a QCall returning a struct
(read back as native garbage); the next call made with either took the program down. Fixed as
a class in `a2060d4`: a box is handed only to a method with an IL body (escalation makes the
caller instead), and a struct return is refused on the leaf path as escalation already refused
it. Measured, then built; EVALUATOR.md has the trace. The same commit dropped the doubled
article from the interpreter's refusals, which re-opened `linq`'s 9 Type-identity rows (the
values changed; re-recorded under their class, `gap`).

**Moved, recorded class by class** (on `a2060d4`; each arm's rows its own):

- **A string set made in the program** (`basics` 3, `nc-generic` 16, `nc-variables` 2 set
  steps): the rows that were refusals now succeed, and the response carries `type`, the
  recorded `expected` class ("hexdbg includes the value's type ..."). `nc-generic`'s 8
  property sets answer the assigned value where netcoredbg answers the one before it, its
  recorded set-response lag (`gap` on netcoredbg). No corpus set runs a setter body: every
  property the corpus sets is an auto-property, written through its backing field as before.
- **A call taking a literal key, offered** (onRequest, `expected`; `collections`' `dictionary["a"]`,
  `views`' `dict["c"]`/`byName["unit"]`, `nc-evalarraysindexers`' 34 `dictsi`/`slist` rows,
  `linq`'s `StartsWith("B")`): the innermost frame that takes the string is offered by name
  (`String.GetNonRandomizedHashCode`, `CompareInfo.Compare`/`IsPrefix`), where step 3 refused
  with "its argument 1 is a string this evaluation built".
- **A struct's presentation offered** (onRequest, `expected`): `Generics.Point`, `ValueTuple`
  and `System.Guid` (`nc-variables`) `ToString`s; `Span`/`ReadOnlySpan` gain a lazy `Proxy View`
  (`SpanDebugView<T>`).
- **Under always** (`gap` on netcoredbg unless named): the literal-key lookups answer the
  oracles' values; `people.Exists(p => p.Name.StartsWith("B"))` answers `true`, sharpdbg's
  answer; two absent keys throw `KeyNotFoundException` (the recorded throw transport, `gap` on
  hexdbg); `byName["unit"]` now stops at the struct the lookup returns ("not rendered yet",
  `gap` on hexdbg); `dictmims[myInts[k]].s` stops at `ceq` between a managed pointer and the
  interpreter's box (`gap` on hexdbg; an interpreter follow-up, EVALUATOR.md).

**Where the always arm runs now.** `tools/func_eval_reach.py` over all 41 against the fixed
engine's whole-suite dump: rows in the thirteen scenarios that carry it, `stepping` (the await
race), and **`collections` (4), `generics` (11), `nc-variables` (2)**, which carry it from
`d5d5206` (sixteen scenarios). Their word-for-word rows -- 52, 15 and 568 -- are recorded under
the onRequest note they match, each group read, plus why the mode cannot move the row (not an
offer and nothing waiting on a call; a user-defined conversion, which no mode makes; a
`ToString` interpretation answers alone; a refusal saying why no call can be made). Their own
rows, four classes: **a struct's `ToString` made** (`{(2,3)}`, `{(1, one, (2,3))}`,
`{(10, ten)}`, the zero `Guid`; sharpdbg's text in braces; `gap` on netcoredbg; `nullable_guid`
is `Guid.NewGuid()`, so that one path is a pair-scoped rule), **a struct's proxy made**
(`Span`'s `Items` then `Raw View`; `gap` on netcoredbg), and **the `ITuple` indexer row**
netcoredbg lists and hexdbg does not, visible again once the tuple expands to its members
(`gap` on hexdbg, as recorded before step 5).

**Rows that now agree with an oracle that did not**, by path, against the 02:46Z archive (the
race-prone `stepping`, `graphs` and `threads` left out): under `always` **83** with netcoredbg
and **82** with sharpdbg (`nc-evalarraysindexers` 64, `views` 4, `linq` 4 with sharpdbg, and
the three new arms against the default arm before), about half of them `.success`/`.message`
shape rows; under `onRequest` **119** with netcoredbg (`nc-generic` 58 and `basics` 12 -- the
string sets and every later read of the variables they changed -- `nc-evalarraysindexers` 34
shape rows of the offers) and **51** with sharpdbg. sharpdbg sets nothing, so every later read
of a value hexdbg can now change differs from it by design (`basics` 12, `nc-generic` 66,
`nc-variables` 7 rows); the harness diffs against netcoredbg only.

**Then the whole suite once, on the triaged commit** (`d5d5206`, 05:20Z-05:44Z, 24 min, to a
scratch dump): **41 of 41 green**. (`stepping` came back red once on the `a2060d4` dump -- the
await-continuation race on netcoredbg/net10.0, 5 frames where the others had 13 -- and green on
its re-run, as the recorded `flaky` class says it may.) `test_diffing` 202, all pass;
vscode-smoke **101/101** (session 5 sets a string through `setExpression` and a property
through `setVariable`, both read back; session 1's `StartsWith("B")` is made from the Debug
Console).

### The user's two decisions: writing calls, and conditions as requests (2026-10-20, linux-x64)

EVALUATOR.md section 8 question 10 ("Built ... the user's two decisions"): a call the
interpreter has proved writes to the program (`Exception.Data`, `TargetSite`/`Source`,
`Delegate.Method`, `Dictionary.Keys`/`Values`, the sorted collections; netcoredbg#238's class)
is made under `always`, offered by name under `onRequest` -- the offer says it writes -- and
made by the expansion or a `repl` evaluate, never under `never` (the interpreter's old store
refusal, word for word). A breakpoint condition, and a logpoint's holes, may make calls under
`onRequest` and `always`, as a `repl` evaluate does; under `never` none.

**Counted first** (`survey_evaluator_gaps.py --walls` on `captures-linux-x64`, the step 5
engine's re-dump): the writing-call refusal held 257 rows in the always arm and 54 in the
default arm; after, 0 and 0 (the default arm's 48 `Keys`/`Values` rows now offers naming the
store).

**`gates` covers decision 2** (the harness's only conditions-and-logpoints scenario): two
breakpoints added on `corpus/Views` at `dequeue1` and `dequeue2` (marker comments on existing
lines, no line moved), both with `condition: wrapped.Contains(1)` -- a call hexdbg makes in the
program (`Queue<T>.Contains` reaches `Array.IndexOf`'s placeholders) -- and the logpoint gained
`has5={wrapped.Contains(5)}`. **The oracles agree with hexdbg**: every arm stops at `dequeue1`
(the queue still holds 1; `wrapped.Count` 4 on all) and none at `dequeue2`; hexdbg's logpoint
writes `has5=false` (netcoredbg and sharpdbg write no logpoints, the recorded class). Before
the decision hexdbg's condition would have been refused and stopped at both. The re-keyed
breakpoint answers (indices 2-3 moved to 4-5) and the two `.stops` memberships were recorded
under their existing notes, the `.stops` notes saying why `dequeue1` is in every membership.
`func_eval_reach.py` finds no `gates` row between the modes: conditions make the same calls
under both.

**Five scenarios moved** (whole suite on `fd75ab8` to a scratch dump, 06:48Z-07:15Z: 36 green,
`gates`, `graphs`, `nc-evaluate` and both exception scenarios with rows), recorded class by
class, each arm's rows its own:

- **A listing is a snapshot after its own calls** (always, and onRequest in `graphs`; `expected`; `nc-exceptionbreakpoint`
  25, `nc-nojmcexceptionbreakpoint` 20, `nc-evaluate` 6, `graphs` 4 + 26): the listing is one
  request run again after each call, so a backing field listed before the property whose
  getter writes it reads the written value -- `_data` a `ListDictionaryInternal` (its runtime
  type), `_source` `"Graphs"`, `_methodBase`, `_exceptionMethod`, `m_toString` -- where
  netcoredbg reads the field first and writes it after. Same final state.
- **The written `ListDictionaryInternal` presented** (always, `gap` on netcoredbg; 51, 38 and
  3 rows): the arms agree `Data` (and `_data`, once written) holds one; hexdbg shows its
  `[DebuggerDisplay]` (`Count = 0`), netcoredbg the type in braces -- the rendering class.
- **Its `[DebuggerTypeProxy]` expanded** (always, `graphs`, `gap` on both): the proxy is made,
  and its `Items` row is refused -- the getter builds an array in the interpretation, which the
  program does not hold -- where netcoredbg lists raw members.
- **`Source` answered through its offer** (onRequest, `graphs`, `expected`): the harness's
  expansion is the request, and makes `get_TargetSite` and `Source` -- `"Graphs"`, netcoredbg's
  value, where step 3 refused it as undecided. And **the same exception's later listing**
  (`error`, `gap` on netcoredbg): that expansion created `_data`, as netcoredbg's own func-eval
  does, so `_data`/`Data` agree as non-null and differ by presentation (display, `Proxy View`
  offered, netcoredbg's `Item` row).
- **The always arm added to `basics`** (`func_eval_reach.py` against the dump: 18 rows, the
  lookup's `Raw View` `Keys`/`Values`, made now; seventeen scenarios carry the arm). Its 35
  rows against netcoredbg are word for word the default arm's, recorded under the onRequest
  note each matches plus why the mode cannot move it. The `Raw View` rows themselves are not
  diffed against netcoredbg at all -- netcoredbg has no `Raw View`, and a member present on one
  side is a membership row, not a subtree -- so `basics` and `views` show the made
  `Keys`/`Values` (`Count = 2`) only against sharpdbg in this count.

**A rule that had come to match too much, found and scoped.** `graphs` judged
`*.children[*:TargetSite]*` and `*.children[*:_exceptionMethod]*` `expected` for every pairing
("MethodBase reflection internals ... runtime handles"). While hexdbg refused `TargetSite` the
subtree was 12 rows; with `TargetSite` made (always) or made by `Source`'s expansion
(onRequest), the rules silently blessed **373** more hexdbg rows of a `RuntimeMethodInfo` --
`rulehits` measured 8 -> 96 and 4 -> 92 (default arm), 8 -> 141 and 4 -> 68 (always) -- offers,
refusals and one wrong answer among them. Both rules are now scoped to the two oracle
pairings, and the hexdbg pairings' 397 rows judged by class: `m_handle`'s value a path rule
(a MethodDesc pointer, different every run), `IntPtr`/`nint` `expected`, the array-count hint
and the enum leaf `expected` (recorded classes), offers under onRequest `expected` (96), the
`ToString` braces `gap` on netcoredbg (23), the snapshot `expected` (26), and **hexdbg's gaps**
(207: values not rendered yet, past-budget offers, interpreter refusals) -- among them a
**wrong answer, `IsCollectible` true where it is false** (5 rows, its own class, `gap`), "execution
ran past the end of the method body", a refusal sentence that lost its start, and a shadowed
base getter that throws `NotImplementedException`: EVALUATOR.md lists them as follow-ups.

**Rows that now agree with an oracle that did not**, by path, against `captures-linux-x64`
(`stepping`, `threads` left out): under `always` **763 with netcoredbg** (`nc-exceptionbreakpoint`
393, `nc-nojmcexceptionbreakpoint` 299, `nc-evaluate` 54 -- every delegate's `Method` --,
`graphs` 17) and **415 with sharpdbg** (`nc-nojmcexceptionbreakpoint` 221,
`nc-exceptionbreakpoint` 98, `views` 52, `nc-evaluate` 18, `graphs` 14, `basics` 12 against the
default arm's old capture); under `onRequest` **12 with netcoredbg and 10 with sharpdbg**
(`graphs`: `Source`, `TargetSite`'s and `Data`'s types, `_source`). Newly differing paths are
mostly new subtrees now read (a `RuntimeMethodInfo`, a proxy's rows), each judged above;
`gates`' `dequeue1` stop is new and agrees in every arm.

**Then the whole suite once, on the triaged tree** (07:31Z-07:56Z, 25 min, to a scratch dump):
40 of 41 green; `graphs` re-opened one always row, `$exception._exceptionMethod.children`,
whose value lists the method's members inline -- `m_handle`'s per-run pointer among them -- so
its fingerprint changes every run. Recorded as a path rule scoped to that path and pairing
(the snapshot class), and `graphs`, `gates` and `basics` re-run live: green. `test_diffing`
202, all pass; vscode-smoke **104/104** (session 5 sets two conditional breakpoints whose
conditions make a P/Invoke: one holds and stops with nothing said, one does not and the
program runs to its end).

### Four follow-ups: conversions in a set, a struct boxed for an object, logpoint holes, Type identity (2026-10-24, linux-x64)

The engine half is EVALUATOR.md section 8 question 10, "Built 2026-10-24". First the
2026-10-20 bug-fix pass, stopped mid-run then, was applied and verified: whole suite 40 of
41 green, the 41st a sharpdbg step in `nc-nojmcasyncstepping` that got no stop within 30 s
while this box was compiling -- it did not reproduce on a quiet re-run, and is not recorded
-- and whose re-run opened sharpdbg's decompiled CoreLib line `470` for two frames already
carrying 473, 485 and 773 under the same note (recorded there: the decompiled line is not
stable run to run). **Keep the box quiet during a whole-suite run**: a compile beside it is
what pushed sharpdbg's first-step decompilation past the 30 s wait.

**Whole suite on the engine with conversions, the boxed struct and logpoint holes: 40 of
41 green, `nc-variables` the one that moved** -- 168 entries (both hexdbg arms), four
classes: a set through a user-defined conversion netcoredbg refuses (13 sets that need a
standard conversion before the operator: `310u`, `testByte`, ..., `varLong = testClass`;
`gap` on netcoredbg), **each checked against the .NET 10 compiler** on a copy of the three
types -- C# accepts the 24 hexdbg performs with the values hexdbg stores and rejects exactly
the 8 it refuses; the read-back after a set both refuse (it shows what the earlier
conversions stored; `gap` on netcoredbg); the response's `type` (the recorded `expected`
class); the converted values rendered by their `ToString` (the recorded step-4 class). The
boxed struct and the logpoint holes moved no row (no scenario asks `GetHashCode` on a struct
in place; `gates`' holes are primitives).

**Whole suite with Type identity added: 39 of 41 green, `linq` and `graphs` moved.**
`linq` (always arm), three classes: `nums.Sum()`/`Max()`/`Min()` answer 25/9/1 and
`words.Count(w => w.Length < 3)` answers 2 -- **all four sharpdbg's values** (`gap` on
netcoredbg, which answers a `TargetParameterCountException` or does not parse the lambda);
the five lambda rows on a `List<int>` and `toSort.Sort` move to the next wall,
`MemoryMarshal.GetArrayDataReference` (a managed-pointer placeholder) with the lambda in
every enclosing frame (`gap` on hexdbg) -- the movement predicted before the run by reading
the source, then measured. `graphs` (always arm), two classes: a `RuntimeParameterInfo`
rendered by its `ToString`, `{Void}`, sharpdbg's text (`gap` on netcoredbg); and
`$exception`'s `TargetSite` listing, which spends past one request's 64 calls both before
and after (74 measured), now offering `Module` and `ReturnType` by name because earlier rows
answer by making their calls (`gap` on hexdbg; the offers expand to the answers). Both
confirmed live, with `nc-variables`.

**A struct copy shown read-only, and enums by name (2026-10-24, the user's decision).**
EVALUATOR.md section 8 question 10, "Built 2026-10-24 ... a struct copy". `graphs`, `views`
and `nc-evalarraysindexers` live: `views` 12 + 1 rows and `graphs` 10, three classes -- a
copy expands to its fields and not its properties (`gap` on hexdbg; netcoredbg lists the
properties its func-eval reads), a `KeyValuePair` copy spelled by its instantiation where
netcoredbg says `__Canon` (`gap` on netcoredbg), and `byName["unit"]` shown `(1, 1)` by its
`[DebuggerDisplay]` from the copy, sharpdbg's text (the recorded display class).
`nc-evalarraysindexers` stayed green because its `dictmsmi[...].i` always-arm rows now agree
with both oracles outright -- the `gap` entries that held them are stale, left for the prune.

**A struct copy's properties, its `ToString`, a copy passed on (2026-10-24, linux-x64).**
EVALUATOR.md section 8 question 10, "Built 2026-10-24 ... a struct copy's properties". Run
live: `views`, `graphs`, `nc-evalarraysindexers`, `collections`, `generics`, `shapes`,
`nc-variables`. One class to triage: `views` 4 rows (onRequest arm), the `Min`/`MinInternal`/
`Max`/`MaxInternal` copies offered by name for `KeyValuePair.ToString`, the recorded class "a
struct's presentation that needs a call, offered" (`expected`). `graphs` went green with
fewer divergences: the copies' row counts now agree with netcoredbg (2 and 3), so the "expands
to its FIELDS" `gap` entries and `views`' two-row counts no longer match anything -- stale,
left for the prune. The rest green with nothing new. `nc-evalarraysindexers`' always arm once
failed to stop within 60 s while this box ran other suites; the quiet re-run was green (not
recorded).

### User-defined operators (2026-10-24, linux-x64)

The engine half is EVALUATOR.md section 8, "Built 2026-10-24 ... user-defined operators",
chosen by count: in `captures-run4` the Phase 1 catch-all sentence was the largest refusal
an oracle answers (76 rows per hexdbg arm), and 45 of those were an operator over a class or
struct of the program's own. **`nc-evaluate` live, both hexdbg arms: 159 divergences per arm
closed** (732 -> 573 onRequest, 628 -> 469 always) -- the 45 expressions now answer what
netcoredbg and sharpdbg answer -- and two classes triaged per pairing, 22 rows each:

- the ten expressions the compiler rejects (`1u + testClass`, `testClass << testClass`, ...)
  now refused with C#'s CS0019, word for word netcoredbg's without its `error CS0019: `
  prefix: `expected`, the M1b note's reasoning (the information a client gets is identical);
- `testStruct2 ^`/`&`/`|` `testStruct2`: `TestOperators3` declares no such operator but an
  `implicit operator int`, so C# binds the predefined `int` operator (0, 777, 777);
  netcoredbg says CS0019, hexdbg and sharpdbg answer the values: `gap` on netcoredbg.

**Every answer and every refusal was checked against the .NET 10 compiler** on a copy of the
three types (compiled, run, and the rejected ten read off its errors), not taken from either
oracle. The `gap` entries the closed rows carried are stale (526 stale of 2113 entries in
`nc-evaluate`, from 164 of 2069), left for the prune. The binder fix found on the way
(`uint` reaching an `int` parameter) moved no row: `nc-evalarraysindexers`, `nc-generic`,
`nc-extensionmethods`, `linq`, `usings`, `display` and `nc-variables` ran live, green with
nothing new.

### Null-conditional access and ?? over a class (2026-10-24, linux-x64)

The engine half is EVALUATOR.md section 8, "Built 2026-10-24 ... null-conditional access":
the next walls by the same count, the last 31 rows of the Phase 1 catch-all an oracle
answers (23 `?.`/`?[`, 7 `??` over class operands, `testString1 + testString1`), and
`(testClass + 1) * 2`. **Every answer and refusal was checked against the .NET 10 compiler**
on a copy of the corpus types, not against either oracle; hexdbg agrees with the compiler on
all 88 such rows the three scenarios ask, netcoredbg on 61, sharpdbg on 81.

**`nc-evaluate` live, both hexdbg arms: 88 divergences per arm closed** (573 -> 485
onRequest, 469 -> 381 always). What remains was triaged per class, the same note for both
arms (the always arm's prefixed as usual), every one `gap`:

- **netcoredbg does not lift** (8 rows per arm, `.type`, `'int'` vs `'int?'`): the existing
  note for the oracle pair, extended -- C# types `child?.i_child` `int?`, as sharpdbg and the
  compiler do;
- **the type of a short-circuited null** (12): netcoredbg reports the *receiver's* type
  (`test_child`, `conditional_access2[]`, `int[]`, `MethodCallTest1`); hexdbg the compiler's,
  from declarations. The same class in `nc-evalarraysindexers` (2 per arm, `sinull?[0]`,
  `siq?[0]`: `int?` from the indexer's return type) and `nc-generic` (2, `test3<string>`:
  `string`, where netcoredbg names the receiver and sharpdbg says `object`; the two arms had
  *agreed* on the receiver's type before, so nothing was recorded);
- **CS0266** (4): `array1?[conditional_access?.member.index]` indexes an array with an `int?`,
  which the compiler rejects; hexdbg and sharpdbg refuse with its sentence, netcoredbg answers
  20. The three result/success/type entries per arm the Phase 1 refusal carried matched the
  row by value with a note that no longer said why, so they were dropped and re-recorded
  under this one;
- **CS1061 after a short-circuit** (4): `methodCallTest2Null?.member.Calc2()` names a member
  `MethodCallTest2` does not have; the existing note ("netcoredbg does not check the rest of an
  expression once a null-conditional has short-circuited") already said so for the oracle
  pair. hexdbg used to answer `null` exactly as netcoredbg does -- the two arms agreed on a
  wrong answer, so no divergence existed to record it;
- **`??` CS0019** (26): word for word netcoredbg's without its `error CS0019: ` prefix. These
  carry the verdict and wording this file already records for the `??` rows that re-opened
  at M3a (`gap` on hexdbg for the missing code). **The user-defined-operators entry above
  recorded the same shape (`testClass >> testClass`) as `expected`**, so one file now holds
  both verdicts for one cause; the `??` rows were kept consistent with their own
  neighbours rather than re-judged, and reconciling the two is left as a decision.

`linq`, `display`, `usings`, `nc-variables` and `nc-extensionmethods` ran live on the change:
green, nothing new. The closed rows' old entries are stale, left for the prune. The Phase 1
catch-all now answers no row an oracle answers.

### Modules, loaded sources and embedded source: no knob (2026-10-24, linux-x64)

hexdbg now answers `modules`, `loadedSources` and `source` (ROADMAP §4A, DESIGN.md §7). Before
deciding whether the harness should capture them, both oracles were asked by hand with this
client at a stop in `corpus/Embedded` (scratch script, not committed): **netcoredbg 3.2.0-1092
fails all three** (`Failed command 'modules' : 0x80004001`, E_NOTIMPL, and advertises neither
capability), **sharpdbg fails all three** ("Request 'modules' is not supported."). A knob would
diff hexdbg against nothing, so there is none, and no negative control. Both oracles emit
`module` events, but their ids are different things by design (netcoredbg the MVID, sharpdbg
the path, hexdbg the session index) and the harness has never recorded module events; not
added either. What both oracles do with a frame in an embedded document whose path exists
nowhere (`/_/Embedded/Helper.cs`): the path only, sharpdbg with `sourceReference: 0` -- a client
cannot show the code. hexdbg gives the frame a reference and serves the text.

Nothing in the suite moves: every corpus document is a file on disk, so no frame or breakpoint
gains a reference, and capabilities are not captured. `basics` and `threads` run live on the
change, green with nothing new (the recorded `threads` count race only). `corpus/Embedded`
is new and has no scenario. The coverage is the engine's `tests/modules.rs` (two live tests),
`ppdb`'s corpus test, and vscode-smoke's sixth session, where VS Code itself sends the `source`
request when it opens the stop.

### Awaiting callers: hexdbg's `[Async]` frames, and a scenario where they are deterministic (2026-10-24, linux-x64)

hexdbg now lists an async method's awaiting callers below the physical frames, read off the
heap (ROADMAP §4E, DESIGN.md §7), as `[Async] Ns.Type.Method(params)` at the await each is
suspended on. That moves `frames` rows wherever an async continuation runs on a pool thread
and the capture's 20 frames reach the bottom; the five async scenarios were run live on the
change (`asynciter`, `stepping`, `nc-asyncstepping`, `nc-nojmcasyncstepping`,
`nc-asynclambdaevaluate`) and triaged per class:

- **`nc-asyncstepping`, 4 rows, `expected`**: at steps 11, 17, 23 and 29 hexdbg lists 12
  frames against netcoredbg's 9 -- the two-against-one bottom of the pool thread (Dispatch,
  StartCallback) and `[Async] ...Program.Main(string[] args)` on lines 40, 43, 46, 47, the
  same lines sharpdbg's synthetic caller frame shows at the same steps. The other steps reach
  the 20-frame cap first and their recorded counts still hold; on this platform the old 9-vs-11
  entries at those four steps no longer match (stale, for `difftest.stale`; the other
  platforms' archives still carry them until they re-dump).
- **`asynciter`, `flaky`**: at `after_await` (after `Task.Yield`) whether `Main` has
  registered its continuation when the pool thread stops is the debuggee's timing -- the
  race already recorded for sharpdbg's synthetic frame on this path, both shapes `flaky` --
  so hexdbg lists 6 or 7 frames. The new 5-vs-7 entry is `flaky`, and the 5-vs-6 entry is
  flipped from `expected` to `flaky` so neither shape prunes the other, as was done for
  sharpdbg on 2026-09-15.
- `stepping`, `nc-nojmcasyncstepping`, `nc-asynclambdaevaluate`: nothing moved on the hexdbg
  pairing (`stepping`'s async `Main` is awaited by the synthesized entry point blocked in
  `GetResult`, not a state machine, so it has no caller; the others reach the cap). The six
  untriaged `stepping` rows of this run are on the netcoredbg-vs-sharpdbg pairing (sharpdbg
  ran `Main`'s continuation inline, 4 frames) and are not this change's.

**`asyncchain` is new** (`corpus/AsyncChain`): `Inner` stopped 200 ms after a `Task.Delay`,
awaited by `Middle` (its second await), `Outer` (its third, after one in a `try` and one in
its `finally`) and `Main`; then `Fanned`, awaited through `Task.WhenAll`'s promise. 36 entries
and 3 rules, each class's wording taken from `asynciter`'s where the class is the same: the
.NET 9 bottom of stack under a timer (`expected`); sharpdbg's pending-breakpoint wording and
frame naming (rules, `expected`), its `success: true` for a failed lookup (`gap`); hexdbg's
early-verified breakpoints, the `error: ` prefix and frame naming (`expected`). The frame
counts are the finding. **At `inner` sharpdbg's three synthetic callers and hexdbg's three
`[Async]` frames agree line and column for line and column (`Middle` 48, `Outer` 40, `Main`
24)** -- two independent reconstructions of the same heap. **At `fanned` sharpdbg lists no
caller**: its walk follows `StateMachine`/`m_stateMachine`/`m_action` fields and delegate
targets, not a promise's own `m_continuationObject`, so `Main` awaiting `WhenAll` is not found;
hexdbg lists `Main` on the `WhenAll` line. Against netcoredbg, which lists no logical frames,
sharpdbg's `fanned` rows differ only in the physical bottom (`expected`), and hexdbg's frame
counts at all three stops are `expected`: the frames are right and netcoredbg's list is not
wrong, only less. Confirmed by a live re-run of `asyncchain`, `asynciter` and
`nc-asyncstepping`, all three green -- and that `asynciter` run caught the other shape of the
race (hexdbg 6 frames, no `[Async] Main`), the flipped entry matching. The chain itself is checked where it is deterministic by
`engine/tests/async_stack.rs`, including the locals of the `[Async]` frames, which no scenario
captures (the harness reads scopes on the top frame only).

### SourceLink: no knob (2026-10-24, linux-x64)

hexdbg now serves a document through its PDB's SourceLink map when `sourceLinkOptions` allows
the URL (ROADMAP §4D, DESIGN.md §6). Neither oracle has SourceLink, read from their source
rather than asked: netcoredbg 3.2.0-1092's source never sets a `sourceReference` and has no
SourceLink reader, and sharpdbg 293d77f always sends `sourceReference: 0` (it decompiles a
module that has no PDB instead). A knob would diff hexdbg against nothing, so there is none.
Nothing in the suite moves: the corpus documents are files on disk (every corpus PDB already
carries the SDK's generated SourceLink map to this repository's GitHub remote, which is never
consulted for a document that is a file), and nothing is allowed by default. `basics` and
`stepping` run live on the change, green with nothing new. `corpus/SourceLinked` is new and
has no scenario.

### Return values on a step over: nothing moves (2026-10-24, linux-x64)

After a step over, hexdbg's `Locals` now lists what the stepped statement's calls returned
-- `$returnValue` (the last call's) and a `<Type>.<Method> returned` row per call -- read at
native breakpoints on each call's return address during the step (ROADMAP §4C,
`engine/src/returns.rs`). **Neither oracle reports a return value** (the 10-04 entry above),
so there is no knob and nothing to diff the rows against; the evidence is
`engine/tests/step_returns.rs` on the new `corpus/Returns`, which has no scenario. **No
recorded row moved**, for two reasons that are the harness's shape, not luck: a landing
records position and not the variables tree (the Stepping section), so the new rows never
reach a capture; and the only landings that evaluate `$returnValue` after a step over
(`stepping`'s `call_add` and `call_local` scripts) step over `var sum = a + b;` and
`var doubled = value * 2;`, which make no call -- hexdbg still says the name does not exist
there, as the 10-19 rows record. `stepping`, `nc-stepping`, `nc-asyncstepping`,
`nc-nojmcasyncstepping`, `nc-nojmcnofilterstepping` and `nc-break` run live on the change,
all green with nothing to triage; the hexdbg `stepping` landings still read 5 (`10`), 8, 8,
12 at the step outs.

### Walked collection views (2026-10-24, linux-x64)

The second half of "Collection views, and the `Raw View` node": the node-backed BCL
collections that section left raw on purpose are now walked (`engine/src/walked.rs`,
ROADMAP §4C "Walked collection views"), still a hardcoded reading with nothing run, so the
`onRequest` and `always` arms show the same view. New corpus `NodeViews` and scenario
`nodeviews` (five arms), twenty-two locals each built so a naive reading is plausibly wrong:
a linked list whose head is not the first node added and with a middle node unlinked;
trees filled out of order with removals, one with a descending comparer (a debugger that
sorted would be caught), one `GetViewBetween` subset; a `ConcurrentQueue` across two
segments, dequeued from; an `ImmutableDictionary` whose comparer forces a hash collision;
an `ArraySegment` from slot 2; the default `ImmutableArray` and `ArraySegment`; a
`PriorityQueue`.

**The harness cannot pair hexdbg with sharpdbg**, the one arm that also views these (it runs
each type's `[DebuggerTypeProxy]` in its interpreter) -- every pairing is against
netcoredbg, which views nothing. So the element-by-element check was made from the dumps
directly: **every walked view's elements equal sharpdbg's, in order**, for all nineteen
viewed locals where sharpdbg's proxy works, the thousand-element ones over their first fifty
(the harness's truncation) and with sharpdbg's `[a] = 1` folding (its recorded `Name =`
defect) taken off the dictionaries. The orders that could have gone wrong did not:
`0, 1, 3` from the moved head, `9, 6, 2` from the comparer, `x, xx, y` with the collision
after its bucket's first pair, `c, a` in bucket order.

**Two decisions, measured rather than argued.** `GetViewBetween`'s `TreeSubSet` is a
`SortedSet<T>` subclass, so the hierarchy walk would have found the `SortedSet` layout --
and with the refusal switched off it read **`Count = 0`** with no elements, a plausible
empty set: its `count` is a cache only a call brings up to date, and its `root` is the
whole set's tree. It is refused by name (`collections::refuses_derived`) and presented as
before (offered under `onRequest`, its proxy made under `always`: 4, 5, 6, sharpdbg's).
`PriorityQueue` is **not viewed**: its array is a heap, and its proxy sorts by the queue's
comparer, which is program code -- the `always` arm shows the proxy's `(a, 1), (b, 2), (c,
3), (d, 4)` where the 4-ary heap the four enqueues (c, a, d, b) sift into holds `a, c, d, b`
-- worked from `PriorityQueue.cs`, the scenario's depth stops above the tuples' fields.
Array order under `[0]`, `[1]`, … would
have been the wrong sequence with the right first element.

**Triage, `nodeviews`, 329 divergences, one note per class and pairing:**

- netcoredbg against hexdbg (112) and hexdbg-always (102): **the collection-views class**
  (87 each, `gap` on netcoredbg; the recorded note extended with the walked types); the
  pending-breakpoint class (3 each, `expected`); **the display class** for the three values
  that are not views -- `TreeSubSet`, `PriorityQueue`, the default `ImmutableArray`
  (`'Uninitialized'`) -- (5 and 6, `gap` on netcoredbg); `TreeSubSet`'s offer under
  `onRequest` (3, `expected`, the writing-call offer's contract) and the proxies made under
  `always` (4, `gap` on netcoredbg); `PriorityQueue`'s `Proxy View` offer (2), its tuples'
  `ToString` offers (8) and its array's paging field (2), all `expected`, recorded classes;
  the default `ImmutableArray`'s indexer rows (2 each, `gap` on hexdbg, the recorded
  indexer class).
- netcoredbg against sharpdbg (80): its views (33, `gap` on netcoredbg), its displays (18,
  `gap` on netcoredbg), no `namedVariables` (22, the recorded class), the breakpoint wording
  and frame name (1 each, `expected`), and **a tenth sharpdbg defect** (5, `gap` on
  sharpdbg, unfiled): for a value-type collection it constructs the proxy with null --
  `ArraySegment<int>`'s `ICollectionDebugView` ("Value cannot be null. (Parameter
  'collection')") and `ImmutableArray<int>`'s results node ("... 'enumerable'") -- and lists
  the thrown `ArgumentNullException`'s members as the value's children, real values and
  default ones alike; `PriorityQueue`'s proxy fails the same way with a
  NullReferenceException. The elements are not shown at all.
- netcoredbg on .NET 10 against .NET 9 (35, `expected`): the BCL's own members differ
  between the runtimes (`ConcurrentDictionary._initialCapacity` is new in 10, the immutable
  nodes' explicit `IBinaryTree` members are gone, `PriorityQueue._unorderedItems` became
  `Capacity`). The fields the walks read are in both.

**`views`**: its `linked`, `sorted` and `sortedSet`, there to measure the fallback, are views
now -- 9 divergences per hexdbg pairing, the same collection-views class. About 95 entries in
`views.json` (mostly the old raw expansions of those three) are stale on this platform and
were left for a prune over every platform's archive, as `difftest.stale` asks. `collections`
re-ran green. The engine test that walked `sorted._set.Min` (`funceval_copies`) now goes
through two `Raw View`s, the same object's path.

### Walked views, second batch, and indexing through them (2026-10-25, linux-x64)

The previous section's "not done" list (ROADMAP §4C, "Walked views, second batch"). New in
`corpus/NodeViews`: an `ImmutableSortedSet` filled out of order and one under a descending
comparer, an `ImmutableHashSet` whose comparer forces a collision, a `ConcurrentBag` filled
from two threads and taken from once, a `Dictionary`'s `.Keys`/`.Values` across a removed
entry and a `SortedDictionary`'s, and four dictionaries for the key lookups -- an `int`-keyed
`ConcurrentDictionary`, an `OrdinalIgnoreCase` one, a `long`-keyed `SortedDictionary` and an
`Ordinal` one. **The program prints its own enumeration of each new view before the stop**
(`[nodeviews] orders ...`), and every view equals it and sharpdbg's proxy-made one:
`1,3,5,7`; `9,6,2`; `x,xx,y`; `20,10,2,1` (the newer queue first, each queue tail first, as
`ToArray` copies it); `c,a,d`; `3,1,4`; `a,b,d`; `1,2,4`. `nodeviews` now also evaluates every
indexer the views answer, in range and past the end, and every lookup, including the two the
view declines.

**Measured before building:** in range, every positional indexer was already answered in
every mode -- by the interpreter running the getter. Past the end, `never` refused and
`onRequest` offered, because the indexer's message is formatted from `System.SR`, whose
initializer the program had not run; only `always` threw. String-keyed lookups were offers
or refusals outside `always` (the interpreter cannot hash a string it built). Now each is the
same answer under every mode, from the fields.

**A netcoredbg defect the corpus tripped, and why the bag's thread is not a local.** The
first live run lost the `netcoredbg/net9.0` arm twice ("adapter exited before responding to
variables"): `DIFFTEST_DAP_LOG` showed it func-evaluating the finished `Thread` local's
`IsBackground` during the locals expansion, which throws `ThreadStateException`, and on .NET 9
that exception escaped as the *debuggee's* unhandled exception and killed it (exit 1,
`Program.cs` line of `Main`). The .NET 10 arm survived the same evaluation. The thread now
lives in a helper, which the scenario does not need to see. Unfiled.

**Triage, 99 new divergences per hexdbg pairing, one note per class and pairing:**

- netcoredbg .NET 10 against .NET 9 (26, `expected`): the recorded member-list class --
  `ImmutableSortedSet`/`ImmutableHashSet` lost `Root` and their nodes the explicit
  `IBinaryTree` members in .NET 10, `ConcurrentDictionary` gained `_initialCapacity`. The
  fields the walks read are in both.
- netcoredbg against sharpdbg (69): the views (13), `namedVariables` (13) and display (18)
  classes, `gap` on netcoredbg / sharpdbg as recorded; **the throw class** (16, `gap` on
  netcoredbg, comparer's `dict[7]` note): both name the program's exception, netcoredbg as a
  success with the exception as the value; **`defaultArray[0]`** (2, `gap` on netcoredbg,
  new): the program throws `NullReferenceException` (`array![index]`), sharpdbg agrees, and
  netcoredbg answers `InvalidOperationException` -- which only the *explicit interface*
  indexers throw (`ThrowInvalidOperationIfNotInitialized`): it bound a member C# cannot reach
  by `defaultArray[0]`; **`sortedInt[20]`/`[25]`** (7, `gap` on netcoredbg): `error: 0xADDR`,
  it does not convert the `int` literal to the `long` key.
- netcoredbg against hexdbg (99) and hexdbg-always (99): the views class extended with the
  new types (57 each, `gap` on netcoredbg); **the throw presented as a refusal** (28 and 32,
  `gap` on hexdbg, basics' `FiveAsLong` class): the same exception and the indexer's own
  message, in hexdbg's refusal shape until the typed throw reaches the surface
  (`walked::threw` is where that changes; value-keyed, so it re-opens); under `always` it
  includes `sortedDict["c"]`, where the view declines and the indexer's call is made and
  throws; `defaultArray[0]` (4 each, `gap` on netcoredbg for the exception, on hexdbg for the
  shape); `sortedInt` (5 each, `gap` on netcoredbg); **the two declined lookups**
  (`concurrentIgnoreCase["a"]`, `sortedDict["c"]`, 4 under onRequest, `expected`): offered by
  name, the mode's contract -- under `OrdinalIgnoreCase` a text match would wrongly say "not
  found", and under the culture comparer not found by text is not proved absent; the
  breakpoint line, moved by the corpus (1 each, `expected`, the recorded class; the old
  130/137 entry is stale on this platform).

`nodeviews`, `views`, `collections`, `comparer` and `nc-evalarraysindexers` green live on the
release build; `tests/test_diffing.py` passes.

### Modern C#: a bug hunt over the non-evaluator surface (2026-10-25, linux-x64)

An agent drove hexdbg and netcoredbg side by side over DAP (a scratch client on
`dapclient.py`, transcripts diffed as text) through scratch programs using records and
`with`, `init`/`required` members, primary constructors, multi-line switch expressions with
`when`, static and capturing local functions, static lambdas, lambdas capturing loop
variables, iterators, `IAsyncEnumerable`/`await foreach`, `using` and `await using`
declarations, `catch when`, `try`/`finally` with a return, constrained generics, `ref
struct`/`Span<T>`/`stackalloc`, tuples and deconstruction, interpolation, `checked`, LINQ
query syntax, collection expressions, top-level statements and file-scoped namespaces --
comparing which lines bind, where each step (in, over, out, step-in targets, set next
statement, just-my-code and step filtering off) lands, the stack, the locals and the
exception stops. A difference was a lead, decided from the C# semantics, the PDB
(`tools/pdbdump`, and the IL) and the runtime, not from netcoredbg. Five were hexdbg's and
are fixed, with engine tests that fail with the fix switched off
(`hexdbg/crates/engine/tests/modern.rs`, and two in `ppdb/tests/corpus.rs`) on a new corpus
program, `corpus/Modern`, and a standing scenario, `modern.json`:

- **A breakpoint on the first line of a multi-line switch expression's statement never
  stopped** (`var result = o switch { ... };`). `resolve_line` took the point ending soonest
  at or after the line -- netcoredbg's rule (`SymbolReader.ResolveBreakPoints`,
  `Position.First`) -- and every arm's point ends before the statement's, so the line bound
  to the first arm and stopped only when that arm was taken. Now a soonest point that starts
  *below* the line, inside a statement starting on (or spanning) it, gives way to that
  statement: the outermost point starting on the line, else the innermost spanning it. An
  arm's own line still binds to the arm. netcoredbg has the same hole (recorded `gap` on it
  in `modern.json`); sharpdbg binds the statement, as hexdbg now does. The binding-sensitive
  scenarios (`nc-srcbreakpointresolve`, `nc-breakpoint`, `collections`, `gates`, `basics`,
  `shapes`) re-ran live, green, nothing moved.
- **`stepInTargets` left out local functions** -- any callee with a generated name was
  dropped, and a local function is the user's own method under one
  (`<Compute>g__Twice|4_0`). Listed now by the name it was written with (`Program.Twice`);
  a lambda's body and a record's `<Clone>$` still are not. Neither oracle has the request.
- **A step out of an async method that had been resumed landed in the method it awaited**,
  at that method's `}`: `Middle` resumes after `await Inner()` inside `Inner`'s `SetResult`,
  so the frame below `Middle`'s `MoveNext` is `Inner`'s, already finished, and the completion
  breakpoint's rule ("a user frame waiting below is a step out away") took it for the
  caller. The same for a step over the resumed method's `}` (a step out), and for `async
  Main`'s continuation run inline under another method. The rule now holds only when the
  `MoveNext` is in its first, synchronous segment (`AsyncMethodBuilderCore.Start` below it);
  a resumed method's caller is the one awaiting its task, read off the heap by
  `frames::async_callers` (the `[Async]` frames' walk), and the step waits for that caller's
  continuation at its await's resume offset, on whichever thread it runs, filtered on the
  instance; resumed with nobody awaiting (a blocking wait on `async Main`'s task) there is
  nothing to step out to and the program runs on, as netcoredbg's does. netcoredbg landed in
  the awaiting caller all along (`SetNotificationForWaitCompletion`); the arms now agree.
  `nc-asyncstepping`, `nc-nojmcasyncstepping`, `asyncchain`, `stepping`, `asynciter`,
  `nc-stepping` and `nc-nojmcnofilterstepping` re-ran live, green, nothing moved -- the
  awaiting-caller landing is the same resume label the old step-in-through-the-runtime route
  reached when the continuation ran inline.
- **An async iterator's step out ran past every `yield return`** -- to the next iteration's
  breakpoint, or the end -- and a step over a `yield return` went on into `Produce`'s next
  iteration: an async iterator hands each value over at `<>v__promiseOfValueOrEnd
  .SetResult(true)`, which the PDB does not mark (it records the awaits, not the yields), so
  only the method's end was a completion point. The hand-overs are read off the IL now
  (`ldarg.0; ldflda <>v__promiseOfValueOrEnd; ldc.i4.1; call SetResult`, Roslyn's lowering)
  and are completion points; a step over a statement that leaves to one is a step out; and
  the consumer awaiting the iterator is found through the promise's `_continuationState`
  (the consumer's state-machine box), so the step lands in the `await foreach` -- and the
  `[Async]` frames now continue below an async iterator to its consumer. netcoredbg's step
  out of `Produce` did not come back within 30 s in the scratch runs, and its step over the
  `yield return` landed in the next iteration as hexdbg's did; not in `modern.json`, whose
  scripts stay where both oracles answer.
- **Where an exception was thrown was nowhere, under `onRequest` and `never`, for a
  rethrown one** -- every unhandled exception out of `async Main`, any fault an `await`
  rethrows: the stop has no user frame (above), and `exceptionInfo`'s `details.stackTrace`
  was absent outside `always`, because the `StackTrace` getter is a call (render.rs, which
  said "nothing is put in its place"). It is now the exception's own captured frames read
  through `ICorDebugExceptionObjectValue::EnumerateExceptionCallStack` (the DAC decoding the
  `_stackTrace` its throws filled, every segment an `await` carried; the binding existed,
  unused), each native IP mapped back to IL and through the PDB to a line: `   at
  Modern.Program.Fail(string message) in .../Program.cs:line 89`, a state machine's `MoveNext`
  named for the method the user wrote, `[StackTraceHidden]` frames dropped, and the
  property's "--- End of stack trace from previous location ---" where it would put one (not
  after an async method's frame) -- the property's shape, in the debugger's naming. Nothing
  runs in the program, so `never` has it too; under `always` the property's own text still
  wins. Still never the stop's frames. `difftest` does not capture `stackTrace` (a rendered
  text, capture.py), so no scenario moves; the engine test (`modern.rs`, launched with
  `rethrown`) and the updated `funceval_rendering.rs` test (which asserted it absent under
  `onRequest` and `never`) fail with it switched off.

`modern.json` runs netcoredbg, sharpdbg and hexdbg on .NET 10 only: under a timer-woken
continuation the stack is twenty frames of runtime plumbing whose composition is the runtime
axis's recorded difference, and the scenario is about where the user's frames are. Its
classes: the two recorded naming rules and the pending wording (reused verbatim);
verified-before-launch (`expected`, reused); netcoredbg's switch-statement binding (`gap`
on netcoredbg, both pairings); and at `middle_after` the frame count, hexdbg's and
sharpdbg's pool-thread bottom and awaiting-caller frames against netcoredbg's physical
stack (`expected`, value-keyed). The program runs its synchronous shapes last so that the
stop netcoredbg never makes does not shift the stops both make out of comparison (stops are
compared where their markers line up).

Left, each with why:

- **A breakpoint on a query clause** (`where d > 1`, `orderby d`, `select d * 10` on lines
  below `from`) binds to the query statement's first line in hexdbg and netcoredbg alike;
  the clause's lambda wholly inside the statement's span is the "lambda passed as an
  argument" case `resolve_line` binds to the call. Roslyn's breakpoint spans (what Visual
  Studio uses) put such a breakpoint in the clause's lambda, but they decide by the token
  at the position: for `.Where(x => x > 1)` on a continuation line the same rule picks the
  statement. Telling the two apart needs the source text, which binding does not read
  today. Shared, so no divergence; a deliberate change, not a fix.
- **The frames of a stop on a rethrown exception stay the physical ones**: the unhandled
  stop out of `async Main` is `EDI.Throw` under `TaskAwaiter` under the `<Main>` stub, with
  no user source, on both hexdbg and the runtime. netcoredbg *replaces* the stack with frames
  parsed from a func-eval'd `$exception.StackTrace` whenever the top frame has no line
  (`GetManagedStackTrace`), which is how its stop shows the throw site -- frames that are not
  the thread's, whose scopes answer nothing. hexdbg keeps the thread's frames and puts the
  throw site in `exceptionInfo` instead (the fifth fix, below), which is where VS Code's
  exception widget shows it. Replacing the frames would be a new rule, not taken here.
- **"User-unhandled" for an exception escaping an `async Task` method**: neither arm stops,
  and that is right -- the handler is `MoveNext`'s own catch, user code, and Roslyn records
  the async catch-handler offset (the debugger's marker for "this catch is the builder's")
  only for `async void`: measured, absent on every `Task`-returning `MoveNext` of the scratch
  programs and present (IL_0079) on the one `async void`. An `async void`'s throw then ends
  unhandled on a pool thread with no user frame on both arms (netcoredbg shows the throw line
  through the stack-trace substitution above). Stopping user-unhandled at the throw from that
  offset is possible and not built.
- **A step out of an `async void` that throws** lands on the `throw` line (the stepper stops in
  `MoveNext`'s generated catch, hidden code shown as the line before it); netcoredbg stops on
  the unhandled exception. Minor; not changed.
- **netcoredbg defects, no hexdbg change**: in a `catch` block (and the `finally` and filter
  cases alike) netcoredbg's stack lists the frames the exception already unwound --
  `Thrower.Sync` at its `throw` and the parent again at its call -- above the parent, where the
  logical stack (hexdbg's) has the catching frame and its callers only; a step over a `throw`
  inside a `try` with a `catch when` visits the `throw` and the `when` twice each (hexdbg:
  `throw`, `when`, `{`, the catch body); and a step out of a record's copy constructor
  (`point with { Y = 5 }`, through `<Clone>$`) lands on the next statement rather than back in
  the unfinished `with` expression.
- **Rendering under `onRequest`, the recorded design rather than defects**: a `ValueTuple`,
  a record and a `Span<T>` local read "not evaluated: this needs a call to ... ToString", and
  a span's expansion is that `ToString` (`System.Span<Int32>[4]`), not its elements -- a
  span's elements need the held JIT placeholders (`wip/spans-2026-10-24`, NEXT.md question
  1); netcoredbg shows `_reference`/`_length` and no elements either.
- **Evaluator-side, left to that work** (`eval/`): a delegate's `Target` row reads "may need the
  type initializer of 'nint' to run first" (`System.IntPtr` has no type initializer; the
  getter's read of `IntPtr.Zero` answers with no storage), and `IEnumerator.Current` of a LINQ
  iterator, an `object` holding a boxed `int`, reads "its value is of type 'object', which is
  not rendered yet" (`eval/getter.rs`).

Agreed on, and so not leads: records' generated members (the copy constructor through
`<Clone>$`, `Deconstruct` not entered), `init` and `required` setters stepped through under
step filtering and entered without it, primary-constructor captures and field initialisers,
local functions and lambdas entered and left alike, a closure's captured loop variable (the
shared `i` and the per-iteration `copy`) in its locals, iterators, `using` disposal entered
from the `}` (twice, inner first), `await using`, `try`/`finally` with a `return`, `checked`
overflow caught, collection expressions, tuples and deconstruction, filters' frames during the
filter (the filter's frame and the throw's frame, both live), every other line of the
binding probe (40 lines across the shapes), and just-my-code off stepping from `ToList()`
into the query's lambdas. Set next statement (hexdbg only) moved within a switch, an
iterator, an async method and around a `stackalloc`, and refused out of a `catch` and a
`finally` with the runtime's own HRESULT.

### A chain through what it built: LINQ intermediates (2026-10-24, linux-x64)

The engine half is EVALUATOR.md section 8 question 8, "Built 2026-10-24 ... a chain through
what it built": an object the interpretation built (an iterator, a `List<int>` from
`FindAll`) is handed to the next link of the chain in the same interpretation instead of
being refused as that link's result; only a chain that *ends* at one is refused, with the
sentence it always had. Every answer was checked against the .NET 10 compiler on a copy of
the corpus types. Five more fixes the chain exposed are in that entry (a bare call's dropped
links, extension methods behind an inapplicable instance method, the generic interface walk,
inference through a class-typed lambda, a lambda answering an object); none of them moved a
recorded row on its own.

**`linq` live: 7 always-arm rows moved, two classes, both `gap`:**

- **`nums.OrderBy(n => n).First()` answered** (4 rows, `netcoredbg/net10.0 vs
  hexdbg-always/net10.0`): 1, the program's `orderedFirst`, sharpdbg's value and the
  compiler's. netcoredbg cannot evaluate a lambda at all. `gap` on netcoredbg.
- **The wall moved to the terminal operator** (3 rows, `.message` of `nums.Select(n => n *
  2).Sum()`, `nums.Take(2).Sum()`, `nums.Where(n => n > 3).Count()`): no longer the
  built-intermediate refusal but the next wall the terminal operator's body reaches, named --
  `Sum`'s `source.GetType()` on an object only this evaluation has (`Object.GetType` is
  `RuntimeHelpers.GetMethodTable`, a placeholder; answering it for a built object is raised
  for the user), and `ListWhereIterator.GetCount`'s span over the list's array (the held
  `GetArrayDataReference` decision). sharpdbg answers 50, 8 and 3. `gap` on hexdbg.

The onRequest arm's rows are unchanged: a watch read never runs program code, so they still
offer `CurrentManagedThreadId`; the REPL, or the offer's expansion, answers what the always
arm answers. `collections`, `graphs`, `views`, `generics`, `comparer`, `members`, `display`,
`shapes`, `nc-extensionmethods`, `nc-evalarraysindexers`, `nc-generic` and `nc-evaluate` ran
live on the change: green, nothing new. The four always-arm entries the moved rows carried
(the "wall moved to the built-intermediate rule" note) no longer match and are left for the
prune.

### Debug Console staples: nothing recorded moves (2026-10-24, linux-x64)

EVALUATOR.md section 8's entries for `nameof`, `default`, interpolated strings, `x is T`,
array creation and tuple literals: Debug Console expressions that fell to the Phase 1
catch-all. **No scenario asks any of them** -- every `evaluate` list in `scenarios/*.json` and
`scenarios/ported/*.json` was searched for each form, and the 2026-10-24 ranking of refusals
(`captures-run5`) has none -- so each answer and refusal was checked against the .NET 10
compiler on copies of the corpus types, and there is nothing to triage. No scenario was added
for them in this sitting; one that asks them is how both oracles would be put beside the
compiler. `linq`, `collections`, `display`, `gates` and `nc-evaluate` ran live on the final tree
(all six entries in): green.

### A throw answered as a throw, and `presentationHint` in the capture (2026-10-25/26, linux-x64)

`EVALUATOR.md` §8 question 4's response shape, built 2026-10-25 and held as
`wip/throws-2026-10-25/` (its agent was stopped while re-verifying), merged 2026-10-26: an
expression that ran and threw is answered `success: true`, result `'<expr>' threw an exception
of type '<T>'`, type `<T>`, `presentationHint.attributes ["failedEvaluation"]` (vsdbg's, measured
for netcoredbg#239), and only a refusal stays `success: false`. The engine carries a throw typed
(`Error::Thrown`) from the interpreter, a call made in the program, its own reads (a null, an
index past an array's end or a `List<T>`'s count, a division by zero), a walked view's indexer
(`walked::threw`) and a `switch` with no matching arm (`SwitchExpressionException`), and the DAP
layer picks the shape from it. A breakpoint condition that throws stops and names the throw as
its error (the user's decision, 2026-10-26; `EVALUATOR.md` §8 q4).

**`presentationHint` is recorded since 2026-10-26** (the user's decision): an `evaluate`
answer's hint, as the adapter sent it, `attributes` sorted (`capture._presentation_hint`).
`normalize` drops a hint's empty members and an empty hint -- sharpdbg puts
`customUIVisualizers: []` (a vsdbg extension field) in every answer's hint, which says nothing.
Absent stays absent: netcoredbg sends no hint at all, and that is a divergence, not an
agreement about nothing. `variables` rows' hints are not recorded (their `lazy` offers are
judged on the row's value, and no throw reached a listing; since a throwing getter's row takes the
throw shape, below, its value carries the shape too). Six negative controls in
`tests/test_diffing.py` (recorded, sorted, absent and empty dropped, a throw against no hint and
against an offer caught at the hint, an empty member no answer and a full one compared).

**Triage, from fresh dumps on `33f071a`** (the merged tree; first the evaluator scenarios and
every scenario with a breakpoint condition, then the whole suite), one note and one verdict per
class, fingerprinted -- 668 entries, recorded by a classifier whose rules are the class definitions, a row no rule
claimed left untriaged:

- **No hint where both arms say it raised** (97, `gap` on netcoredbg): both arms name the same
  exception; sharpdbg or hexdbg marks the answer `failedEvaluation`, netcoredbg sends no hint, so
  a client cannot tell its exception-as-the-value from a value -- the recorded netcoredbg#239
  gap, now visible in the capture.
- **The throw's result text** (59, `gap` on netcoredbg): `success` and `type` now agree with
  netcoredbg and only `.result` differs, `'{System.IndexOutOfRangeException}'` against the
  throw's sentence. The rows that said "gap on hexdbg until the shape changes" are superseded.
- **An onRequest offer's `lazy` hint** (176, `expected`): hexdbg marks an offer as DAP says to;
  netcoredbg runs the code implicitly. The offer itself stays judged on its `.result` row.
- **The hint follows its row** (302, `gap`, netcoredbg against sharpdbg): sharpdbg marks *every*
  failure `failedEvaluation` (a refusal included, over its success-true error transport), where
  netcoredbg refused or answered; the row's own `.success`/`.result` entry already judges that
  disagreement, a gap in every row recorded here. Worth knowing for the hint's meaning:
  sharpdbg's `failedEvaluation` is not "threw", vsdbg's is.
- **`defaultArray[0]`** (6, `gap` on netcoredbg), **`sortedInt[25]`** (10, `gap` on
  netcoredbg), **`uninitialized.uninitialized?.test3<string>(...)`** (5, `gap` on netcoredbg):
  the recorded classes, re-opened by the shape -- netcoredbg's `InvalidOperationException` from
  an interface indexer C# cannot reach, its `error: 0xADDR` for an unconverted key, its "the name
  does not exist" for a null dereference.
- **A throw through a doubted static is offered** (`nc-evaluate`, onRequest):
  `MethodCallTest2.member1` reads null because its type's initializer has not run, and a call
  through it would throw in the interpretation -- the default's null, not the program's.
  Offered; against netcoredbg's `6` for `Calc2()` `expected` (4), against its `error: 0xADDR`
  for `Calc1()` (CS0176 once initialized) `gap` on netcoredbg (8).
- **The throwing condition** (1, `nc-breakpoint`, `gap` on netcoredbg): hexdbg's breakpoint says
  `'method_with_exc()' threw an exception of type 'System.Exception'`; netcoredbg says the
  condition must evaluate to a boolean, result type `System.Exception` -- the thrown exception
  taken for the call's value.

**Pruned: 283 entries this change superseded**, chosen by rule, not by eye: stale against the
same dump, under a hexdbg pairing, on a row (an expression at a stop, or a stop's breakpoint
message) that received one of the throw-class entries above under the same pairing -- the
refusal-shaped rows of "A THROW PRESENTED AS A REFUSAL", "An indexer whose getter genuinely
throws", "Calling a method on a null receiver throws", the escalation throws, the old condition
sentence, and the always-arm copies (`basics` 8, `comparer` 12, `nodeviews` 70, `nc-evaluate`
26, `nc-evalarraysindexers` 165, `nc-generic` 1, `nc-breakpoint` 1). The shape changed on every
platform, so these are dead everywhere; every other stale entry was left alone. The patch's own
prune of 187, judged against captures from before its merge, was not taken. The 52-entry
netcoredbg-vs-sharpdbg throw class keeps its verdict; its last sentence, which still said our
engine "must answer success:false", is reworded to the settled rule (52 notes).

**The whole suite, live on the merged tree** (45 scenarios, 15:06Z-15:41Z, re-diffed from its
dump once the second batch above was recorded): 42 green; `stepping` (netcoredbg's recorded await-continuation race, its frame counts),
`nc-nojmcasyncstepping` (sharpdbg's step errors at a runtime frame) and `nc-unhandledexception`
(the netcoredbg .NET 9 arm) showed only oracle-side rows of recorded races and were green on a
live re-run. `tests/test_diffing.py`: every control passes (208 checks). The classifier and the
prune were scratch tools (rules over the divergence and the two arms' evaluate records); a row
no rule claimed was never recorded.

**On the merge with the binder and `GetType` work** (2026-10-26, `33cc036`, the whole suite
live again, 45 scenarios): two more throws take the shape -- a failed reference cast
(`InvalidCastException`, no scenario asks one) and `Max`/`Average` over an empty sequence the
interpretation built (`linq`, always arm: **empty-sequence throw**, 10, `gap` on netcoredbg,
which cannot evaluate a lambda; 2 superseded entries pruned), with `linq`'s new rows' `lazy`
(23) and sharpdbg-hint (2) rows in their classes. One row moved for a reason that is not a
throw: the always arm's `SerializationStackTraceString` budget offer in `nc-exceptionbreakpoint`
and `nc-nojmcexceptionbreakpoint` now names `SR.get_Word_At` where it named
`SR.get_StackTrace_InFileLineNumber` -- the 64-call listing budget (question 7 in NEXT.md) runs
out one call further on after the merge; same cause, same `gap`, re-recorded and the old entry
pruned. 40 green live; `linq` and those two green once recorded; `threads` (sharpdbg naming a
thread `<No Name>` that netcoredbg calls `<No name>`, one row) green on a live re-run; and
`stepping` showed the recorded
await-continuation race (frame counts only, the program's dispatched-or-inline continuation) on
three of four runs today, green on the fourth.

#### The three that were still refusals: a getter's row, a lambda's body, a type initializer (2026-10-26, linux-x64)

`EVALUATOR.md` §8 question 4 named three places a throw was still a refusal; all three now take
the throw shape. **A property row whose getter throws** is answered as Visual Studio shows one --
`'raised.Getters.Refused' threw an exception of type 'System.InvalidOperationException'`, the
row's full expression (Roslyn's `ResultProvider`, `Resources.ExceptionThrown`, the C# result
formatter's public source), typed, `failedEvaluation` on the wire, opening to the exception where
the program holds one -- where it read `<unavailable: the getter threw ...>`; under `onRequest` a
getter a call away stays an offer. **A lambda's body that throws** is raised at the `Invoke`
(`cil::Memory::delegate_threw`, built the same day by the lifted `int?` work and reused, not
duplicated); the catch rule's refusal around `Person.Apply` is unchanged. **A type initializer
that throws** is the program's `TypeInitializationException`, opened to and held for the session.

**What the oracles send for a throwing getter's row**, read off the wire (`DIFFTEST_DAP_LOG`,
`members`): netcoredbg runs the getter and shows the exception as the value
(`{System.InvalidOperationException}`, type the exception's, expandable, an `evaluateName`, no
hint); sharpdbg shows the exception's `ToString()` -- type, message, stack trace with the source
path -- typed and expandable, no hint on a row. `variables` rows' hints are still not captured;
the row's value carries the shape.

**Corpus and rows.** `corpus/Members` gains `Raising` (`Refused` constructs and throws, `Quotient`
divides by zero, `Loaded` calls a P/Invoke whose library is absent) under `Raised.Getters`, the
local declared last so no recorded local moves, and one level down so the scenario's depth
captures the throwing rows' shape and not every exception's fields (the exception scenarios'
subject; at depth they were 50-odd rows of `_ipForWatsonBuckets`, `TargetSite` and the like per
pairing). `members` evaluates `raised` and the three getters; `linq` adds
`nums.Select(n => 10 / (n - n)).First()`. No scenario reaches a throwing type initializer.

**Triage** (from a dump of the merged tree, fingerprinted, one note per class): the recorded
classes where the cause is the same -- the 52-entry oracle throw class for the getters' evaluates
(netcoredbg vs sharpdbg, `gap`), no hint where both arms say it raised (`gap` on netcoredbg), the
throw's result text (`gap` on netcoredbg), the onRequest offer of `Loaded` and its `lazy` hint
(`expected`) -- and five new classes: **the row's form of the throw** (hexdbg's sentence against
netcoredbg's exception-as-the-value, `gap` on netcoredbg); **the oracles' row values**
(netcoredbg's `{T}` against sharpdbg's `ToString()`, neither Visual Studio's text, `gap`); **no
object for an interpreter-raised throw** (`Refused`, `Quotient`: nothing ran in the program, so no
`namedVariables` where netcoredbg expands 26 members; `gap` on hexdbg -- Visual Studio, which
func-evals the getter, would open one); **no count on a throw's reference** (`Loaded` under
`always` opens to the program's `DllNotFoundException` but sends no `namedVariables`; `gap` on
hexdbg, small); and for linq's row, **netcoredbg cannot parse a lambda** against hexdbg's offer
(`onRequest`, `expected`), hexdbg's throw (`always`, `gap` on netcoredbg) and sharpdbg's
`error: Evaluation threw System.DivideByZeroException` (`gap` on netcoredbg). The `linq` rows of
`youngest.Apply(...)` keep their recorded refusal. `graphs`' four `ReturnType`/`ReturnParameter`
entries that read `<unavailable: the getter threw System.NotImplementedException>` are no longer
reached (green before and after).

### Patterns and `switch` expressions: nothing recorded moves (2026-10-25, linux-x64)

EVALUATOR.md section 8's "patterns after `is`, and `switch` expressions". No scenario asks a
pattern or a `switch` expression (every `evaluate` list was searched for ` is ` and `switch`),
so the 342 expressions behind `hexdbg/crates/engine/tests/patterns.rs` were checked against the
.NET 10 compiler instead. The change also touches three things recorded rows could reach -- the
lexer (`}}` in an interpolation hole), the `?` after a type in `as`, and the fold's `?:` -- so
fifteen scenarios ran live on the tree merged with the working branch: `linq`, `gates`,
`nc-evaluate`, `collections`, `display`, `generics`, `members`, `views`, `shapes`, `usings`,
`modern`, `nc-evalarraysindexers`, `nc-extensionmethods`, `nc-generic`, `nc-variables` --
green, untriaged 0 in every pairing. No scenario was added, as for the staples.

### The binder's follow-ups, and oracle evidence for its rows (2026-10-26, linux-x64)

EVALUATOR.md section 8, "the binder's follow-ups". Three changes, each triaged per class;
`tools/triage_classes_binder_followups.json` is the table the new rows were recorded from
(24 classes: 105 divergences on the first runs, and 25 the throw presentation's merge re-opened,
each claimed exactly once by `triage_coverage.py`).

- **A `Nullable<T>` result renders as its value** (`linq`): `maybes.Take(3).Sum()` and `.Max()`
  under `always` were the struct copy `{12}` / `{8}`, recorded `gap on hexdbg`. Now `12` and
  `8` typed `int?`, sharpdbg's answer; the eight rows are re-noted to the one cause left,
  netcoredbg's bare HRESULT (`gap on netcoredbg`), and the two `{12}`/`{8}` entries retired.
- **Lifted operators** (`linq`): `maybes.Where(m => m > 100).Max()` under `always` stopped at
  the lambda's `int?` parameter; it is `null`, `int?`, the program's `maybesNoneMax` and
  sharpdbg's answer (4 rows, `gap on netcoredbg`, which cannot evaluate a lambda). The
  operators themselves were missing everywhere (`someInt > 3` on a local was the Phase 1
  catch-all), but no scenario asks an operator over a `T?` local, so `generics`,
  `nc-evaluate`, `display` and `members` ran live on the change with nothing moved; the
  rows are `hexdbg/crates/engine/tests/lifted.rs`'s, checked against the .NET 10 compiler.
- **A scenario for corpus `Enumerators`** (`scenarios/enumerators.json`, new), and five rows
  appended to `basics` (whose corpus holds `numbers`, `chain` and `Probes`), so the binder's
  2026-10-25 rows have both oracles beside them. `enumerators` asks `iterator.Current`,
  `boxed.Current`, `(object)5` and the failing `(System.Collections.IList)iterator`; `basics`
  adds `Basics.Probes.Id<object>(7)`, `numbers.GetLength(0)` (`numbers.Length` was already
  asked), `numbers.GetEnumerator()`, `((System.Collections.IEnumerable)numbers).GetEnumerator()`
  and the failing `(string)(object)chain`. What the oracles said:
  - **sharpdbg agrees with every answer hexdbg gives**: `iterator.Current` 7, `(object)5` 5,
    `Id<object>(7)` 7 (each typed `int`), `GetLength(0)` 5 under `always`; `boxed.Current`
    is 4 on all five arms. Both failing casts are InvalidCastException on both, sharpdbg
    presenting it as `success: true` with "error: CIL execution failed ... (castclass):
    InvalidCastException" and hexdbg -- since the throw presentation merged -- as Visual Studio
    does, "'expr' threw an exception of type 'System.InvalidCastException'" with
    `failedEvaluation` (re-triaged as one class per scenario; sharpdbg's own
    `failedEvaluation` hint on them is the recorded hint class). netcoredbg has no
    cast at all (`CastExpression not implemented!`), cannot find an explicitly implemented
    `Current` by name, and answers a bare HRESULT for the calls. All `gap on netcoredbg`.
  - **The one row where sharpdbg is ahead**: `numbers.GetEnumerator()` (both spellings).
    sharpdbg runs it in the program and shows the new `{System.ArrayEnumerator}`; hexdbg runs
    it in the interpretation and refuses the object it built (question 8, stage 2, not
    decided). `gap` on hexdbg and on netcoredbg.
  - Under `onRequest`, `GetLength(0)` is offered (its IL reaches
    `RuntimeHelpers.GetMethodTable`, made only by a call in the program, which a watch read
    never makes): `expected`, the mode's contract.
  - **A presentation question the new scenario raised**: expanding the iterator, hexdbg lists
    the lowering's own fields (`<>1__state`, `<>2__current`, `<>l__initialThreadId`,
    `<>3__start`) where netcoredbg hides every field whose name begins with `<` by design
    (`IsSynthesizedLocalName` in its evaluator). Recorded `gap` on hexdbg, not blessed, and
    raised rather than decided: Visual Studio's answer was not checked (vsdbg's EULA).
    **Decided 2026-10-31 (hide, as netcoredbg does) and built**: see "The compiler's own
    fields" below; the two entries are pruned.
  - The rest are the classes every scenario records (breakpoint wording and resolution,
    frame names, sharpdbg's missing paging hints, collection views).

- **The three refusals the binder left** (`basics`, two more rows): `((object)5) + 1` is the
  compiler's CS0019 on both hexdbg arms, the sentence sharpdbg gives too (as `success: true`
  with "error: "); `numbers.GetValue(2)` is 4, `int`, under `always` (sharpdbg's answer) and
  offered under `onRequest` (`expected`); netcoredbg has no cast and a bare HRESULT for the
  call (`gap on netcoredbg`). `numbers.LongLength`'s refusal under `never` is a sentence now;
  no scenario has a `never` arm, so it is `binder_basics.rs`'s.

  `enumerators` live and `basics` from its dump: green. One netcoredbg arm printed
  `OSError(9, 'Bad file descriptor')` at teardown in the first `enumerators` run under four
  agents' load and captured its stop; the live re-run did not repeat it.

### The nullable follow-ups (2026-10-26, linux-x64)

EVALUATOR.md section 8, the binder's follow-ups, item 2a: a cast to a primitive's `T?`,
`GetValueOrDefault` on an `int?` lambda parameter, a `T?` passed on to a call taking one.
Thirteen rows, every value checked on the .NET 10 runtime; sharpdbg agrees with every hexdbg
value. Triaged from a `--dump` of the live run, one class per cause, fingerprinted entries only:

- `generics`, **a cast to `T?`** (`(long?)someInt`, `(int?)5`, `(int?)null`, `(long?)noneInt`,
  `(bool?)someInt`'s CS0030): netcoredbg parses no nullable type in a cast
  (`SyntaxKindNotImplementedException: NullableType not implemented!`, net10.0 and net9.0).
  `gap on netcoredbg`, every pairing with it.
- `generics`, `someInt.GetValueOrDefault()` and `noneInt.GetValueOrDefault(5)`: all five arms
  agree (7, 5). No entry.
- `generics`, `Nullable.Compare(someInt, noneInt)`: netcoredbg's bare `error: 0xADDR`;
  `gap on netcoredbg`.
- `generics`, `Nullable.Compare(someInt + 1, someInt)`: netcoredbg's CS0019 over `int?` and
  `int`, which C# does not say (it has no lifted operators); `gap on netcoredbg`. hexdbg under
  `onRequest` offers the row (`Comparer<int>.Default`'s initializer); its `presentationHint`
  under the recorded `{"lazy": true}` note (linq `01188d841099c633`), `expected`.
- `linq`, four rows over `maybes`' lambda parameter (`m.GetValueOrDefault() > 3`,
  `GetValueOrDefault(9) > 5`, `Nullable.Equals(m, 8)`, `Nullable.Compare(m + 1, 5) == 0`):
  netcoredbg evaluates no lambda, `gap on netcoredbg` against sharpdbg and hexdbg `always`;
  against hexdbg `onRequest` the row is the LINQ chain's offer (the iterator's
  `CurrentManagedThreadId`), the mode's contract, `expected`, and its hint under the same
  recorded note.

### The `T?` family (2026-10-31, linux-x64)

EVALUATOR.md section 8, "Built 2026-10-31 ... the `T?` family": a lambda returning a `T?`,
members of a `T?` parameter, a member after a cast to `T?` or a lifted operator, boxing a `T?`,
a null answer's type, and two wrong answers fixed on the way (`noneInt.Value` answered 0;
`object.Equals(noneInt, null)` answered false). Twelve rows appended to `generics`' `evaluate`
list and eleven to `linq`'s -- no corpus change, no breakpoint moved -- every value checked on
the .NET 10 runtime. Triaged from a `--dump` of the live run, one class per cause, fingerprinted
entries only:

- `generics`, **a member after a cast to `T?`** (`((int?)5).HasValue`, `((long?)someInt).Value`):
  netcoredbg's `NullableType not implemented!`; `gap on netcoredbg`, every pairing.
- `generics`, **a cast to `object`/an interface of a `T?` the program holds, and `(string)null`**:
  netcoredbg's `CastExpression not implemented!`; `gap on netcoredbg`. sharpdbg's values agree
  (7, null) but it types `(object)someInt`, `(object)noneInt` and `(IComparable)someInt` `int?`
  where hexdbg reads the box's `int` (as for `(object)5`) or the static `object`, and
  `(string)null` `object` where C#'s static type is `string`; not diffed (no pairing between
  the two), recorded here.
- `generics`, **a member of a lifted operator's `T?`** (`(someInt + 1).Value`, `(noneInt +
  1).HasValue`, `(noneInt + 1).ToString()`): netcoredbg's CS0019 over `int?` and `int`;
  `gap on netcoredbg`.
- `generics`, **`noneInt.Value`**: hexdbg and sharpdbg answer the runtime's
  InvalidOperationException; netcoredbg "does not exist in the current context" (the ROADMAP 4B
  finding); `gap on netcoredbg`.
- `generics`, **a `T?` passed to `object`** (`object.Equals(noneInt, null)`,
  `object.Equals(someInt + 1, 8)`): netcoredbg's bare `error: 0xADDR`; `gap on netcoredbg`. Under
  the sharpdbg pairing `object.Equals(noneInt, null)` has its own entry: **sharpdbg answers
  `false`** (it boxes the `Nullable<int>` struct, the defect hexdbg had), the runtime `true`,
  `gap` on both -- a sharpdbg defect to report upstream.
- `linq`, **the lambda parse**: netcoredbg refuses every expression with a lambda (`Parameter not
  implemented!`); `gap on netcoredbg` against sharpdbg (which agrees with every hexdbg value;
  `people.Find(p => p.Age > 100)`'s null it types `System.__Canon`, the shared generic's
  canonical type, where hexdbg reads the declared `Linq.Person`), against the always arm, and
  against the onRequest arm's five rows that build no iterator.
- `linq`, **the onRequest arm's five iterator rows**, offered at `CurrentManagedThreadId`:
  `expected` (the mode's contract), the result under one note and the offer's other fields
  (success, type, message, `presentationHint` `{"lazy": true}`) under another.
- `linq`, **`maybes.Where(m => m).Count()`**: the compiler's CS0029 on hexdbg (success false),
  Roslyn's CS0029 and CS1662 on sharpdbg (success true, `error: ...`); netcoredbg's parse;
  `gap on netcoredbg`.

### A throw's type reads as Visual Studio's, and an interpreted throw's object (2026-10-31, linux-x64)

The user's decisions (b), (f) and (g) of 2026-10-31 (`hexdbg/EVALUATOR.md` section 8 question
4, "Built 2026-10-31"): a throw's `type` is `declared {thrown}` where the declared type is
worked out (vsdbg's `int {System.Exception}` for `Bcd(5,6)`, netcoredbg#239; Roslyn's
`ResultProvider.GetTypeName`), its reference carries `namedVariables`, and an exception an
interpretation threw is made in the program where a call is allowed. The whole suite live on
the change (46 scenarios, 27 minutes, dumped): 37 green, nine with 83 untriaged rows, all under
a netcoredbg-vs-hexdbg pairing, in four classes, each checked row by row before recording:

- **The type shape** (69 rows: `nc-evalarraysindexers` 36, `nodeviews` 15, `members` 10,
  `nc-evaluate` 4, `basics` 2, `comparer` 2; `expected`): both arms raised the same exception --
  the one in hexdbg's braces is netcoredbg's whole type, checked for every row -- and differ only
  in the shape the user chose (`'System.IndexOutOfRangeException'` against `'int
  {System.IndexOutOfRangeException}'`, `'VSCodeTestEvalArraysIndexers.MyString
  {System.ArgumentOutOfRangeException}'` for `listms[5]`). netcoredbg's type is consistent with
  its own shape (the exception as the value, its `.result`/hint gap beside it).
- **Rows netcoredbg cannot evaluate** (9: the casts `(string)(object)chain` and
  `(System.Collections.IList)iterator`, the lambda `roamers.FindIndex(...)`, `sortedInt[25]`,
  `uninitialized.uninitialized?.test3<string>(...)`; and **`defaultArray[0]`** (2), netcoredbg's
  `InvalidOperationException` from an interface indexer C# cannot reach): each re-recorded under
  its own old note and verdict (`gap` on netcoredbg) with a sentence saying the type re-opened
  it, and the 11 superseded entries pruned.
- **The made exception's row count** (3, `members`, always arm: 25 against 26, 31 against 32;
  `gap` on hexdbg): the recorded const-`Static members` class (`graphs`), now visible on these
  rows because they carry a count at all; the three superseded "no count" entries pruned.

The always arm's `raised.Getters.Refused`/`Quotient` rows now open to an exception made in the
program, so netcoredbg's reference on them is matched and no row moved for (g) beyond the counts.
**Live re-run of the nine after recording: all green.** `tests/test_diffing.py`: all controls
pass. The other stale entries `--stale` lists in these files are value-keyed and may be live on
osx or win; they were left alone.

**The throw-type walk's gaps, closed (2026-10-31, linux-x64, an agent worktree).** The walk
behind `declared {thrown}` (`binder::static_type_name`) now types, from declarations alone, a
member after a parenthesised operator, cast or `?.` group, a `?.` chain ending at a value type
(lifted to `T?`), `??`, keyword-qualified statics, and a call by the binder's own overload
resolution and inference over the arguments' static types (generic and LINQ extension methods);
`hexdbg/EVALUATOR.md` section 8 question 4, "The walk's gaps, closed 2026-10-31". Run live with a
dump: `basics`, `comparer`, `enumerators`, `generics`, `linq`, `members`, `nodeviews`, and the
ported `nc-evaluate`, `nc-evalarraysindexers`, `nc-generic`, `nc-extensionmethods` (every
scenario whose adjudications hold a throw row). Nine rows re-opened, one class, each checked
against the compiler's `typeof` over the same declarations:

- **Rows netcoredbg cannot evaluate, re-typed** (9 entries: `generics` `noneInt.Value` under both
  hexdbg arms, now `int {System.InvalidOperationException}`; `linq`'s
  `trips.ConvertAll(t => t.Next.Next).Count` under both arms `int {..NullReferenceException}`, and
  under the always arm `nums.Select(n => 10 / (n - n)).First()` `int {..DivideByZeroException}`,
  `nums.Where(n => n > 100).Average()` `double {..InvalidOperationException}`, `.Max()` `int
  {..}`, `roamers.Select(p => p.Home.City).Last()` `string {..}`, `trips.Select(t =>
  t.Next.Next).Last()` `Linq.Trip {..}`): netcoredbg has no type at all (it cannot parse a lambda,
  or evaluate `Nullable<T>`'s members), so these are not the type-shape class (`expected`, where
  both arms raised and differ only in shape) but each row's own recorded gap, **re-recorded under
  its old note and verdict** (`gap` on netcoredbg) with a sentence saying the declared type
  re-opened it; the 9 superseded fingerprints (the exception-alone types) pruned -- the type is
  the binder's, platform-independent, so no platform's capture can match them again.

No `expected` entry was needed: no row whose both arms answer a throw changed type. The
`MinValue / -1` (`OverflowException`) and `== null` (reference equality, or the type's own
`operator ==`) changes built the same day move no scenario row: no scenario asks either.

**A span over the program's array, and `OrderBy(..)` then an aggregate (2026-10-31).** Two
decisions of the user's: `MemoryMarshal.GetArrayDataReference` and `Unsafe.Add` answered by the
interpreter (`wip/spans-2026-10-24/`, ported and taken), and a lambda the expression wrote
compared with a program delegate answered "not the same object" (question (d)); EVALUATOR.md
section 8, next to the 2026-09-24 placeholder decision and in the LINQ intermediates entry.
`linq` gains nine rows, **appended** (the `Spans` class appended to `corpus/Linq` with a module
initializer, so no breakpoint line moved): `Spans.Empty.Any`/`All`, `Spans.NoInts.Count`,
`Spans.Some.Count`/`First`, `new int[] { 4, 6 }.Sum()`, `nums.OrderBy(n => n).Sum()`/
`.ElementAt(2)`/`.Count()`. Triaged from a `--dump` of the live run, one class per cause,
fingerprinted entries only, then confirmed green live:

- **The lambda parse**, netcoredbg against sharpdbg on the eight new lambda rows (sharpdbg false,
  true, 0, 2, 8, 25, 5, 5, each the .NET 10.0.13 runtime's), and against the always arm on the
  rows it now answers -- `nums.Any`/`All`/`Count`/`First` with a lambda (true, true, 3, 5, which
  stopped at `GetArrayDataReference`), `nums.Where(n => n > 3).Count()` 3, the five `Spans` rows,
  `nums.OrderBy(n => n).Count()` 5 (which never sorts and answered before): `gap on netcoredbg`.
- **`new int[] { 4, 6 }.Sum()`**: netcoredbg's `OmittedArraySizeExpression not implemented!`
  against sharpdbg's and the always arm's 10; `gap on netcoredbg`, per pairing.
- **The onRequest arm's nine new rows offered** (at `GetMethodTable`, `CurrentManagedThreadId`
  or `Vector.get_IsHardwareAccelerated`): `expected`, the mode's contract.
- **`people.FindIndex(p => p.Initial == 'C')` under onRequest** answers 2 with no call
  (`String.get_Chars` is `Unsafe.Add` moved by zero), where it was offered: `gap on netcoredbg`.
- **`OrderBy(..).Max()`/`.Sum()`/`.ElementAt(2)` under always**: past the key-selector
  comparison, refused at `Unsafe.IsAddressLessThan` (`Enumerable.FillIncrementing`), a JIT
  placeholder nobody has admitted, where sharpdbg answers 9, 25, 5: `gap on hexdbg` (and on
  netcoredbg).
- **`toSort.Sort((a, b) => ...)` under always** reaches the comparison and is refused by the
  catch rule (the program wraps the lambda's division by zero in `InvalidOperationException`,
  sharpdbg's answer): `gap on hexdbg`.

The entries quoting the walls these rows left (`GetArrayDataReference`, "comparing a lambda
...", the `String.get_Chars` offer) are stale on this platform and left for a cross-platform
prune (`--stale` on `linq`: 114 of 1735 entries, most from earlier reorders). Run live the same
day, green with nothing to triage: `collections`, `views`, `comparer`, `gates`, `usings`,
`generics`, `basics`, `members`, `enumerators`, `nc-evalarraysindexers`, `nc-extensionmethods`,
`nc-evaluate`, `nc-generic`.

### The compiler's own fields (2026-10-31, linux-x64)

The user's decision (e) of 2026-10-31: **hide an expansion's compiler-generated `<`-named
fields, as netcoredbg does**. The question `enumerators` raised (above, "The binder's
follow-ups"), measured first on all three references and then built.

**What each does**, read from source and measured on a new corpus, `Generated` (an instance
iterator with a hoisted local, a closure over a parameter, an outer scope's local and `this`,
a capture-free lambda, an anonymous type, a positional record, auto-properties, a primary
constructor's captured parameter, a fixed buffer, and a struct a getter makes), through a
throwaway scenario at depth 3, not committed:

- **netcoredbg** (`InternalWalkMembers`, src/debugger/evaluator.cpp): skips every field whose
  name begins with `<` or `CS$<` (`IsSynthesizedLocalName`), static or not, and lists
  properties through their getters. The same walk serves its evaluator's member lookup
  (`FollowFields`), so a hidden field cannot be reached by name either. The iterator expands
  to `limit` and the two explicit `Current`s; the closure's display class to `offset` alone;
  the lambda cache `<>c` is not expandable.
- **sharpdbg** (`AddFields`, ManagedDebugger_VariableInfo.cs; its `IsCompilerGeneratedFieldName`
  is netcoredbg's test, credited): Roslyn's `GeneratedNameParser` classifies the name; a
  hoisted local `<i>5__1` is shown as `i` **on any object's expansion**, every other generated
  kind is hidden. Its iterator shows `limit`, **`i`** and the two `Current`s (under a `Raw
  View` node); the display class `offset`.
- **Visual Studio**, from Roslyn's result provider (MIT source, `TypeHelpers.cs` and
  `CSharpResultProvider.TryGetGeneratedMemberDisplay` at `main`; not vsdbg): hides every member
  whose name begins with `<` or contains a `$` (`GeneratedMetadataNames.IsCompilerGenerated`),
  except a primary constructor's `<seed>P`, displayed as `seed`; all of them are shown in
  the raw view (`, raw`). Read, not run.

**What hexdbg does now** (`browsable::is_generated_name`, netcoredbg's test verbatim, read by
`browsable::for_field` as `Never`, so every field walk and the `namedVariables` count agree;
a struct copy's expansion filters the same names). Per edge case:

- **An iterator or async state machine expanded as a value**: its parameters (`limit`) and its
  `Current` properties; not `<>1__state`, `<>2__current`, `<>l__initialThreadId`,
  `<>3__limit`, `<>4__this` or the hoisted `<i>5__1`. Exactly netcoredbg's set.
- **A closure's display class** (a delegate's `_target`/`Target`): the captured locals of the
  lambda's own scope (`offset`); not `<>4__this` and not `CS$<>8__locals1`, the link to the
  enclosing scope's display class. netcoredbg's and sharpdbg's set.
- **The lambda cache `<>c`**: its statics are `<>9` and the cached delegates; nothing is left,
  so it is no longer expandable (it offered a `Static members` node). netcoredbg's answer.
- **Auto-property backing fields `<X>k__BackingField`, records' positional members**: still
  shown, as the property `X`, read from the field (no getter). netcoredbg shows the same row
  by running the getter. Unchanged.
- **Anonymous types**: unchanged; the compiler already marks `<Name>i__Field`
  `[DebuggerBrowsable(Never)]`, and the properties `Name`, `Count` are listed. All three agree.
- **A record's `EqualityContract`**: a property, not a `<`-named field, so not this rule's;
  hexdbg still lists it after the fields, answered `<unavailable>` (a `System.Type` is not
  rendered), where both oracles list it first and expand the `RuntimeType`. Unchanged.
- **A primary constructor's `<seed>P`**: already hidden by the compiler's `Never` on a live
  object (all three arms; "The auto-property trap" above); now also hidden on a **struct copy**,
  which listed it. Visual Studio would show it as `seed` (above).
- **A fixed buffer**: the field is the user's `Data`; only its *type* is
  `<Data>e__FixedBuffer`. Shown, with its `FixedElementField`. All three agree.
- **Inside the method's own frame** -- an iterator's or async method's `MoveNext`, a lambda's
  body -- nothing changes: `frames.rs` reads the raw fields and shows `<>4__this` as `this`, a
  hoisted local by its own name (scoped by the PDB), a display class's captures (outer scopes'
  included) as locals.
- **The evaluator**: a `<`-name is not a C# identifier and hexdbg's lexer does not take one, so
  nothing could be typed to reach a hidden field before or after; getters that read one
  (`Current` reading `<>2__current`, `anonymous.Name`, `seeded.Doubled`) work as before.
- **A collection's `Raw View`**: the same walk, so the same rule. CoreLib's collections have
  no `<`-named fields but auto-property backing fields, which stay.

**What this loses, recorded rather than worked around**, since the decision was "as netcoredbg
does": an iterator or state machine looked at from *outside* its method no longer shows how far
it has got (`<>1__state`), its hoisted locals (sharpdbg shows them as `i`; netcoredbg and VS do
not) or the object it belongs to (`<>4__this`); a display class looked at through a delegate no
longer reaches the enclosing scope's captures (`step`) or the captured `this` behind
`CS$<>8__locals1` and `<>4__this` (none of the three references shows them). Each is visible
from inside the method's own frame. Visual Studio keeps all of it reachable through `, raw`;
hexdbg has no raw specifier for an object, so here they are not reachable at all.

`hexdbg/crates/engine/tests/generated_names.rs`: five tests on `Generated`, three of which fail
with the rule off (the iterator's nine rows, the display class's `CS$<>8__locals1`, the copy's
`<factor>P`); two guard what must stay. `browsable.rs` has a unit test of the name test.

**Triage.** The divergence is gone where it was recorded: `enumerators`' two `gap` entries on
the iterator's `namedVariables` (hexdbg 7, netcoredbg 3) under both hexdbg pairings no longer
match and are pruned. The rule is platform-independent (a name test on metadata), so they are
stale on every platform. In `nc-evaluate`, hexdbg's `_target`/`Target` rows for `lambda2` (a
capture-free lambda, `Program.<>c`) offered `namedVariables: 1`, a `Static members` node of
`<>9` and the cached delegates, where netcoredbg offered none; those entries were judged `gap
on netcoredbg` ("the value is expandable and it does not say so"), a judgement this change
shows to have been about bookkeeping. hexdbg agrees with netcoredbg now and the fifteen
entries are pruned: `_target.namedVariables` at stops 9-13 under both hexdbg pairings (ten) and
`Target.namedVariables` at stops 9-13 under the always pairing (five; under onRequest that row
is offered lazily and carries no hint). The same rows' `value` and `type` entries are another
cause (the `nint` initializer) and stay. `lambda1`'s display class (`DisplayClass11_0`, one
captured local) is unchanged. No platform file (`adjudications/platform/`) has an entry on any
of these paths. Every other scenario of the whole-suite run is unmoved by the change.

### `OrderBy(..)` then an aggregate, and combined LINQ operators (2026-10-31, second round, linux-x64)

Three decisions of the user's, built (EVALUATOR.md section 8, next to the placeholder
admissions and in the LINQ intermediates entry): **`Unsafe.IsAddressLessThan` admitted only for
two element pointers into the same array** (an index comparison, inside the 2026-09-24 line as
`Unsafe.Add` is); **`ldftn`/`ldvirtftn` and `newobj` of a delegate type** made in the
interpreter's own heap and invoked by interpreting the method (interpreter capability, not a
placeholder; never handed to the program); and **a lambda the expression wrote compared with
null answers `false`** (two lambdas stay refused). `linq` gains thirteen rows, **appended** (no
corpus change, so no breakpoint line moved): `nums.OrderBy(n => -n).ElementAt(1)`,
`.Skip(1).First()`, `.Take(2).Sum()`, `OrderBy(n => n % 3).ThenBy(n => n).ElementAt(1)`,
`people.OrderBy(p => p.Age).ElementAt(1).Name`, `nums.OrderBy(n => n).Average()`,
`.ToList()[1]`, `people.OrderBy(p => p.Age).Sum(p => p.Age)`, `nums.Where(n => n > 2).Where(n =>
n < 9).Count()`/`.Sum()`, `nums.Select(n => n * 2).Select(n => n + 1).Sum()`, `nums.Where(n => n >
2).Where(n => 10 / (n - 5) > 0).Count()` (throws) and `nums.Where(n => n > 3).ToList().Count`
(stays refused). Triaged from a `--dump` of the live run, one class per cause, fingerprinted
entries only (179), then confirmed green live:

- **The lambda parse, netcoredbg against sharpdbg** on the thirteen rows (52): sharpdbg answers 7,
  3, 4, 9, "Ann", 5, 3, 102, 3, 15, 55, `DivideByZeroException` and 3 -- each the .NET 10.0.13
  runtime's value or throw (a scratch program over the corpus values): `gap on netcoredbg`.
- **The onRequest arm's thirteen rows offered** at `CurrentManagedThreadId` (65): `expected`, the
  mode's contract.
- **The always arm's answers** (56): the eleven new value rows and the three earlier ones that
  were refused at `IsAddressLessThan` -- `nums.OrderBy(n => n).Max()` 9, `.Sum()` 25,
  `.ElementAt(2)` 5 -- each the runtime's and sharpdbg's, against netcoredbg's lambda parse:
  `gap on netcoredbg`.
- **The combined predicate that throws** (5): the program's `DivideByZeroException` raised where
  the closure delegate LINQ made is invoked, as sharpdbg and the runtime throw it: `gap on
  netcoredbg`.
- **`nums.Where(n => n > 3).ToList().Count`** (1): refused at `Unsafe.As<TFrom, TTo>(ref TFrom)`,
  the placeholder the 2026-09-24 line keeps refused, where sharpdbg answers 3: `gap on hexdbg`.

**Pruned, four entries**, all `netcoredbg/net10.0 vs hexdbg-always/net10.0` `.message` entries
whose right value is a refusal this tree can no longer produce on any platform (the row now
answers, so the path holds no message at all): `037d224f7a0eb3e2`, `09a55b717e893094` and
`fe5e01812f0d6a1e` (`nums.OrderBy(n => n).Max()`/`.ElementAt(2)`/`.Sum()` at
`Unsafe.IsAddressLessThan`), and `577cbdb05847b7ee` (`nums.OrderBy(n => n).Max()` at the older
"comparing a lambda ..." wall, stale since question (d) was built). No entry anywhere recorded
an `ldftn` wall. `--stale` on `linq` otherwise lists 113 value-keyed entries left for a
cross-platform prune, as before. Run live after recording: `linq` green; `collections` and
`views` green; `generics` has **one untriaged class not of this change**: `noneInt.Value.type`
reads `int {System.InvalidOperationException}` under both hexdbg arms where the recorded entries
say `'System.InvalidOperationException'` -- decision (b)'s Visual-Studio-style declared type,
merged before this work; nothing here touches a property getter's throw. Left for whoever
triages (b).

### The stepping race's other linux-x64 shapes (2026-10-31, linux-x64)

`stepping`'s await-continuation race (the `flaky` entries in `adjudications/stepping.json`)
had linux-x64 entries only for a pairing split between the inline and the dispatched branch.
Sixteen runs of one build (`--dump` each; 8 green) found the others, all at `stops[4]`/`[5]`
(`before_loop`, `foreach_header`) and their steps, nothing elsewhere:

- **Both arms dispatched**, and the counts still differ, because each debugger lists the same
  pool stack to a different depth: netcoredbg to `WorkerThreadStart` (5 frames, 6 at the step
  into the lambda), hexdbg one further to `Thread.StartCallback` (6/7), sharpdbg to
  `StartCallback` and `[Native to Managed Transition]` (7/8). Visible only when the race puts
  both arms on that branch. (netcoredbg on linux-arm64 lists `StartCallback`; on x64 it does
  not.)
- **A third branch, synchronous**: `DelayedAsync`'s task already complete at Main's `await`,
  so Main ran on inside its first call -- `MoveNext`, `AsyncMethodBuilderCore.Start`, `Main`,
  `<Main>`: 4 frames, 5 at the step. Seen for netcoredbg/net10.0 (3 runs of 16) and sharpdbg
  (1); against netcoredbg/net9.0 the names of frames 2 and 3 differ as well.

One cause, one note, 66 fingerprinted `flaky` entries; no rule. Six live re-runs after: green,
one of them on a recorded shape.

### sharpdbg `c726bb2`: 142 commits, and what they moved (2026-12-10, linux-x64)

The pin moved from `293d77f` (2026-09-02) to `c726bb2` (upstream's 2026-12-07 commit) on the
user's decision. **Upstream has targeted .NET 11 since 2026-11-06**, so the oracle now needs a
.NET 11 SDK beside the .NET 10 one, and a `global.json` at the repository root keeps the
corpus on a .NET 10 compiler (`CLAUDE.md`, "Fetched, not committed"). The whole suite re-ran:
**989 rows re-opened in the sharpdbg pairing and 2 in its self-check, in 22 scenarios**;
every one is judged, as entries, in 65 causes -- 851 `gap`, 198 `expected` (1,049 entries: the
rows, and the stops this pairing had never reached). No rule was added. Live, 46 of 46 green.
`upstream-drafts-2026-12-10.md` holds sixteen drafts, none filed.

**What upstream fixed, as the suite saw it:**

- **`setVariable` works** (upstream 0da871c, `supportsSetVariable: true`): the assignment is
  compiled with Roslyn, so a refusal carries the compiler's diagnostic (CS0266, CS0029,
  CS0031, CS0664, CS0200) where netcoredbg's message is `''`, and user-defined implicit
  conversions are performed where netcoredbg refuses them (55 rows, `gap` on netcoredbg).
  `nc-variables` alone moved 546 rows: the refusal-and-its-consequences note of 0.1.17 matches
  almost nothing now. `setExpression` is still refused.
- **Hit counts and logpoints** (8e64005, 8273b38), `breakpointLocations`, `gotoTargets`,
  `modules`: 14 capabilities advertised, where the old pin had 8.
- **Breakpoints are bound by path, not by file name** (1d3331d, 89dd7d8; sharpdbg#57):
  `nc-srcbreakpointresolve` walks its chain for the first time, 30 stops to netcoredbg's 33.
- **`DebuggerDisplay` has its own parser** (7acd929, f383f49; sharpdbg#51 and #53): nested
  displays compose, `\{` is honoured, a failed fragment is shown in place, an inherited
  attribute is found. `RootHidden` lifts an object's members (3b768db; #55). Indexers are no
  longer listed as `Item` (cb54f12). `exceptionInfo` reports inner exceptions (d9009f9).
- **The interpreter**: `string.Empty`, a boxed `T?`, a watch on an `nint`, a null receiver
  reported as `NullReferenceException` rather than an internal CIL error (789bc4e, f383f49);
  an evaluation that runs too long is aborted after five seconds (722b0a8).
- **A failed breakpoint condition stops** (sharpdbg#54).

**What is new on sharpdbg's side, `gap` on sharpdbg** (the drafts' letters):

- (j) a `sbyte`/`short` through a user-defined conversion is zero-extended and **written to
  the program as 254 for -2, with `success: true`**; (k) a struct's listing is stale after a
  set on its member; (l) `RootHidden` on a scalar drops the value from the tree; (m) a throwing
  `DebuggerTypeProxy` constructor now fails the whole `variables` request (d10a99b turned #56's
  wrong children into no children); (n) `PriorityQueue` shows an exception's members as its
  own.
- (o)-(q) where on a line a breakpoint binds: the latest-starting sequence point (verified in
  a function nobody calls; in a lambda's brace instead of the call), a blank line inside a
  delegate moved up and out of it, a field initialiser bound in one constructor; (r) an
  unreadable `hitCondition` never fires; (s) a breakpoint in an attributed method stops under
  just-my-code.
- (t) a `stepOut` from `async Main` stops in the compiler's `<Main>` at line 0 (ac901e5);
  (u) a `stepIn` from a `using` block's brace steps over `Dispose()` (8236f13). The attribute
  gap (#52) is unchanged and still puts both stepping chains out of phase from the same steps.
- (v) a timed-out evaluation is `success: true`; (w) an `nint` watch is typed `long`; (x) a
  null read through a trivial getter is typed by its backing field (45 rows: `Exception`'s
  `SerializationWatsonBuckets` as `byte[]`); (y) decompiled runtime frames name a source no
  standard client can open.

**"A netcoredbg async step lost" (the 0.1.17 section above) is not supported at this pin.**
The `stepOver` from `nc-asyncstepping`'s `test_async_void2` ends at the `test_async_void3`
breakpoint on netcoredbg, on hexdbg and now on sharpdbg too (upstream ca1b88a changed its
walk); only sharpdbg 0.1.17 stopped on line 73 first. Three arms agreeing does not settle
whether line 73 was the right landing, so the ten stack-shape rows still at that step stay
`gap` and are not blessed, under a note that says this.

**Judgement calls a reader may want to reverse** (each is one note in one store): the
decompiled location on runtime frames, `gap` on sharpdbg (y); the `SerializationWatsonBuckets`
type, `gap` on sharpdbg (x); `RootHidden` on a scalar, `gap` on sharpdbg (l); a static named
through a struct's reference in `setVariable`, refused by sharpdbg with CS0176, `expected`
(both defensible; netcoredbg's own test drives it the other way); a jagged array's text,
`expected`; the order of a lambda's lifted captures, `expected`.

**Where this pin is ahead of hexdbg** (the drafts' last section): `double? = <a type with an
implicit operator to int>` is performed (hexdbg and netcoredbg refuse it; C# accepts it), a
refused set carries the compiler's diagnostic, a tuple is rendered element by element with
quoted strings, and `exceptionInfo.description` names the innermost exception's message.

**Stale entries.** `python -m difftest.stale captures-linux-x64` reports 7,366 entries nothing
matches on this platform (5,352 before the day's changes); `nc-variables` holds 1,394 of them.
**Not pruned**: one platform's view, and the other two machines have not run the new pin.
Prune from all three archives once they have.

**Notes re-written, not rows re-judged** (14 entries): the ten `nc-asyncstepping` rows above;
`nc-nojmcasyncstepping`'s step-13 `reason` (the stop is (t) now, not a landing in the
runtime); `nc-evaluate`'s `TestTimeOut()` `success` and `message`, which had sat under a
generic-invocation note that never described them. Ninety `nc-nojmcasyncstepping` entries keep
the 0.1.17 chain note: its class and verdict hold, and the `Object..ctor()` landing it names
is Windows' (this platform lands on `Program.cs:54`, as the 2026-10-19 linux note says).

**For the other machines.** Install a .NET 11 SDK, run `python tools/get_sharpdbg.py`, then
the suite. Expect rows this box did not see wherever a value is per platform -- above all the
decompiled lines on runtime frames, which follow CoreLib's IL -- and expect the first no-JMC
step to be slow while sharpdbg decompiles CoreLib into a cold `SharpIdeSymbolCache` (the
recorded load class: re-run that scenario alone before recording anything).

### Outermost escalation in the suite (2026-12-10, linux-x64)

hexdbg's escalation now makes the outermost eligible frame, not the nearest
(`hexdbg/EVALUATOR.md`, "Taken 2026-12-10: outermost escalation"). In the harness that is
**328 re-opened rows in six scenarios and no wrong answer**: 323 `onRequest` offers that name
a different call -- the getter the row is for (`Exception.get_TargetSite`,
`Delegate.get_Method`) where they named the call nearest the wall -- `expected`, one note; and
5 `always` rows in `graphs` answered `{Void}` / `{System.Void}` where the call budget used to
run out, the recorded rendering class, `gap` on netcoredbg. The two exception-breakpoint
chains carry 277 of the 323: every stop lists an exception whose `TargetSite` and `StackTrace`
rows are offers.

## Reported upstream

Every sharpdbg finding above was filed on 2026-09-07, one issue per cause, with the corpus
shapes as the repro: sharpdbg#51 (`DebuggerDisplay` rendering, six defects), #52 (`stepIn`
entering attributed methods), #53 (a nested value going through `ToString()`), #54 (a
breakpoint condition that fails to evaluate passed silently), #55 (`RootHidden` not lifting
an object), #56 (a throwing `DebuggerTypeProxy` constructor), #57 (breakpoints bound by file
name), #58 (a captured parameter listed twice), #59 (the thread list). Earlier: #47 and #48,
fixed in 0.1.17; #49 and #50, open.

Two findings were combined because the measurement said they share a root cause. The
`box of {Value}` fragment rendering `box of Display.Money`, and the dictionary view rendering
`[origin] = Views.Point`, are both a value nested inside another value going through
`ToString()` rather than its own display, and a list element in the same run renders
correctly, which is what makes it one bug in two places rather than two bugs.

**netcoredbg's findings were filed on 2026-09-10 as netcoredbg#238 to #250**, thirteen
issues, one per cause, after a survey of every recorded class where the verdict names
netcoredbg as the arm at fault (50 classes; the rest are design differences such as the
collection view, or too small to stand alone). Repros are netcoredbg's own test-suite
programs wherever the class was found in a ported scenario, with the wire text quoted and
the three platforms' archives checked for the ones that matter. In the order filed:
#238 expanding an exception runs its lazy getters and mutates it (the 309-entry class);
#239 a throwing `evaluate` answered `success: true` with the exception object as the value;
#240 no diagnostic on failure, `error: 0x80070057` on 28 of 30 failed evaluates and an
empty message on 280 of 286 refused sets (the 207 + 280 classes); #241 expansion calling
the `Item` indexer with no argument; #242 `DebuggerBrowsable(Never)` ignored on fields and
statics and `RootHidden` ignored, linked to their open #226; #243 `setFunctionBreakpoints`
answering `line: 0`; #244 floats rendered `9.8999996`; #245 the unwound try frame listed as
live in a catch; #246 `.Length` on an array and `.HasValue` on a `Nullable<T>` not resolving;
#247 `setExpression` answering the pre-assignment value and the stale tree after a struct
set; #248 `308L` refused for a `ulong`; #249 "Innermost exception" naming the direct inner
one; #250 the just-my-code skip reported as "No symbols have been loaded". Not filed: the
async `stepOver` that runs past its target (16 entries), for want of a crisp repro. The
tracker is effectively one maintainer who answers nearly everything and fixes slowly
(median close 19 days, p90 198, seven closes in the last 180 days), so the value of filing
is attribution first: a `gap` on netcoredbg is now citable rather than our opinion.

**The first two replies came back on 2026-09-10, both disputing, and one of them was
right.** On **#239** (a throwing `evaluate` answered `success: true` with the exception
object as the value) the maintainer answered "Please, use MS C# debuggers as reference" and
quoted vsdbg's wire output, which does answer `success: true`. He is right about that half,
and the issue's headline was too strong. But his own reference answers the other half
against him, and so does the arm we already run: vsdbg's result reads `'Bcd(5,6)' threw an
exception of type 'System.Exception'` with `presentationHint.attributes: ["failedEvaluation"]`
and the exception behind a `variablesReference`; sharpdbg's reads `error: Evaluation threw
System.IndexOutOfRangeException` **with the same `failedEvaluation` hint**; netcoredbg's
reads `{System.IndexOutOfRangeException}` and carries **no `presentationHint` field at all**.
Three of four implementations signal it. That last point is read off the raw DAP wire rather
than off a capture — `DIFFTEST_DAP_LOG` on `nc-evalarraysindexers`, because the capture does
not record `presentationHint` and the claim is about `presentationHint`, and a report that
has not been checked on the wire should not be sent. netcoredbg is **one field away**: it
already returns the exception object expandably, with `variablesReference` and
`namedVariables: 26`; it simply never says the evaluation failed. The verdict on the
52-entry class stands, its note needs re-wording to say *what* the gap is, and
`hexdbg/EVALUATOR.md` §8 question 4 is rewritten around the measurement: a refusal stays
`success: false` with a reason, a throw follows vsdbg.

On **#238** (expanding an exception runs its lazy getters and mutates it) the reply is "This
is proper behaviour in case user manually inspect `$exception` object" — a design position,
not a correction, and it does not reach the measured part of the report: the mutation
happens on a plain `variables` expansion rather than on an explicit property read, it
persists in the debuggee after the debugger has looked, and it makes two consecutive
expansions of the same object disagree. Recorded as disputed. It changes nothing on our
side except to make the M2 rule explicit: hexdbg reads fields without calling anything, and
a property that must run a getter is an evaluation the user asked for.

**Neither reply is answered, by decision (2026-09-12).** A follow-up on #239 was written and
not sent. The reports stand on their evidence, and filing was for attribution rather than
persuasion — a `gap` on netcoredbg is citable now instead of being our opinion. Talking a
maintainer out of a stated design position is not what this harness is for, and no work of
ours waits on his answer. If either behaviour changes upstream, the value-keyed
adjudications re-open by themselves; that mechanism is the one that is meant to notice, not
a person re-reading a thread.

**Nothing was sent as a pull request, and that is a rule rather than a preference.** Writing
the oracle's fix ourselves costs exactly what patching it locally would: "an oracle we have
fixed is no longer independent evidence" (`CLAUDE.md`). It matters most on the surfaces
hexdbg is diffing right now, since a `DebuggerDisplay` or collection-view fix of ours landing
upstream would make the two arms agree because we made them agree. The one place the cost is
near zero is behaviour fixed by an external specification rather than by our judgement, and
even there the maintainer's own pattern is to implement from a precise diagnosis himself
(sharpdbg#42, where a posted patch was reimplemented by him inside an hour).

## The evaluator backlog, counted by expression kind

`tools/survey_evaluator_gaps.py` answers the question Phase 3's kick-off asked: of the
2,517 recorded `gap` entries that are the Phase 1 evaluator refusing what it does not do,
which milestone closes which, so `hexdbg/EVALUATOR.md` §5 orders M2-M4 by count instead of
by expectation.

```
python tools/survey_evaluator_gaps.py                      # the tables
python tools/survey_evaluator_gaps.py --samples            # examples per bucket
python tools/survey_evaluator_gaps.py --list M4            # one bucket in full
python tools/survey_evaluator_gaps.py --self-test          # 17 controls on the classifier
```

**It classifies from the captures, not from the notes**, and that distinction is the whole
reason it is a tool rather than a `grep`. A note is a judgement written on the day it was
recorded; the entry it sits on can go on matching by value while the note's *reason* stops
being true. The recorded example is `nc-evalarraysindexers`'s `List<T>` index paths, whose
note still says hexdbg refuses the indexer months after `5c8b029` taught it to answer one.
So the survey reads `captures-win-x64/<scenario>/hexdbg_net10.0.json` (the archive is a
`--captures` flag, and the numbers are only as current as whatever it is pointed at — on
2026-09-13 it was still reading a 2026-09-10 archive and reporting 1,000 M1 entries that
M1b had closed) and uses the engine's own
refusal message, which names the missing feature exactly: an indexer message is M4, a
property message is M2, and the catch-all "Phase 1 supports identifiers, field access ..."
means the expression was refused on its *shape*, which a syntax pass then breaks down. An
expression the archive shows succeeding is reported as `stale`, not counted as a gap. Use
an archive no older than the engine, for the reason `--prune` has the same rule.

Two readings in it are easy to get wrong and are pinned by the controls. An index whose
receiver is an **array or a `List<T>`** is not waiting on M4 — Phase 1 indexes both, so
`array1[ 1 ]` is waiting on the parser and nothing else; the receiver's declared type comes
from the capture's own variables rather than from the corpus source. And `<` is a comparison
in `i1 < i2` and a generic argument list in `schofmy.retu<string>("abc")`.

**What it measured, 2026-09-12.** Phase 3's whole backlog, the evaluator class plus the
property and func-eval classes recorded under ten other notes:

| closes | entries | |
|---|---|---|
| M1 parser | 1,000 | the largest single slice, and nothing in it needs a debuggee call |
| M2 properties | 436 | 32 in the evaluator class, 404 at object-expansion paths |
| M3 method calls | 767 | the widest spread: five scenarios; 261 carry generic arguments |
| M4 indexers | 697 | 688 of them in `nc-evalarraysindexers` alone |
| M6 the rest | 98 | string assignment 77, the tree-backed views 21 |

A further 35 are the unrun-`.cctor` class, which is a settled design question rather than a
milestone (§8 question 3; answered in the message rather than in the value by item 11,
2026-09-18, and still `gap` because a reader does expect the element), and 1,127 entries in 43 classes are not Phase 3's to close at all - gaps on the
oracle, or Phase 2 presentation - and are listed by the tool rather than dropped, so a new
class shows up the next time someone runs it.

Two of those numbers overturned an expectation, and both are recorded in `EVALUATOR.md` §5:
properties were expected to be the largest slice and are the smallest of the three, and
indexers look larger than they are because one ported test asks the same handful of
indexers under a dozen spacings each. The order stays M2 -> M3 -> M4 anyway, now with a
reason: an indexer is a property getter that takes arguments, so M4 is M2's getter
interpretation plus M3's overload resolution, and building it first builds both out of order.

**It also found 56 stale entries** (14 expressions) that the harness's own report confirms:
`python -m difftest.stale captures-win --only nc-evalarraysindexers` counts 84 stale in that
file. They are not pruned - only the Windows archive is current, and pruning against an
archive older than the engine is the recorded trap that nearly cost the Phase 2 judgements.

**Re-measured 2026-09-13, after M1b and M2.** The table above is kept as it was measured;
these are the numbers that replaced it. M1 fell 1,000 -> 420 when M1b landed, and **M2 is
now 0**: its evaluator class went 32 -> 0 with M2a and its ~315 object-expansion entries
went stale with M2b, replaced by thirteen classes of finer-grained judgement. M3 (767) and
M4 (688) are unchanged and M3 is next. Two cautions the tool now prints itself: it
overstates M1 and understates M3 by ~168 entries, because a user-defined `operator +` is a
method call and the classifier reads syntax; and its "rest of the backlog" section groups by
*note text*, so an entry whose note went stale still appears there until the prune runs.
Read the stale report beside it.

**Re-measured 2026-09-15, after M3b.** M3 is **0**, from 261 after M3a and 767 at the
start; every entry that carried type arguments or was declared by a generic type either
answers now (`stale` 320, from 324 — the same re-triage list, one milestone on) or is
refused for a reason the note has to be rewritten to say (`renote` 66). M1 (420) and M4
(688) are unchanged, and M4 is next. The struct rows M3b left are not in this table at all,
because the survey reads `.evaluate` paths and they are property rows on an expansion;
`tools/triage_classes_m3b.json` counts them: 12 in `views` for a getter returning a struct,
6 for a `ref T`, 2 in `members` for `initobj`, and the one expression, `mcTest3.Calc1(1.0M)`.

## Known limits

- Two adapters exist. That is enough to make a divergence informative but not enough to
  adjudicate one: where the arms disagree there is no majority, only two opinions and a
  judgement call recorded in a file. Several `gap` notes say which arm looks right and
  why; none of them is proof.
- **466 divergences in the hand-written suite and 8,564 in the ported one are recorded as
  `gap`** — real differences, deliberately not blessed, plus 10 and 26 `gap` rules covering
  many instances each. (Counted 2026-09-05 as entries with `"verdict": "gap"` in
  `scenarios/adjudications/*.json` and `scenarios/ported/adjudications/*.json`; the figures
  that stood here before, 197 and 1,353, were from an earlier and smaller suite and were
  not re-counted as it grew. Re-count that way rather than trusting this line.) A green run
  means every divergence has been *looked at*, not that the debuggers agree.
- **Nothing here asserts an independently correct value.** Every judgement is relative:
  the arms agree, or a recorded adjudication says which is right. That structurally cannot
  catch both debuggers being wrong the same way — and the ported suite makes the
  temptation concrete, since netcoredbg's own expected values were right there and were
  deliberately left behind (`corpus/ported/NOTICE.md` says why). A golden-value mode is a
  real and different kind of test, and is not built.
- **The harness now captures stepping, but the ported tests do not use it yet.** The
  `stepping` scenario exercises it against a hand-written program; `port_netcoredbg.py`
  still harvests only expressions, so netcoredbg's 345 stepping calls and 335 `WasStep`
  assertions remain corpus programs with their assertions dropped. Teaching the porter to
  harvest a step script from a `Label.Checkpoint` chain is the next coverage win.
- **Exception breakpoint filters, function breakpoints, the thread list, conditional
  breakpoints and breakpoints set into the running process are captured now** (the five
  sections above) and so is attach (the sixth); `setVariable` and `setExpression` were
  already. Every surface the `--all` ports are about is captured; what the ports leave
  behind is the porter's one-stop fallback for a chain that asserts a single hit; the
  two-file `VSCodeTestSrcBreakpointResolve` is ported since 2026-09-05, with a `path`
  spelling per breakpoint entry ("Source path resolution" above).
- **A set's read-back walks the variables tree, not `evaluate`**, so it sees what a
  client's Variables pane would see. That is deliberate, and it means a stale tree (the
  struct-field case above) is reported as the value not changing. The static-member case
  is looked up under the synthetic `Static members` child.
- **The only non-differential check is the set response against its read-back.** The
  empty refusal messages, for instance, were still read off a capture by hand; nothing
  flags a `success: false` with no `message`, and nothing checks a stop's `evaluate`
  against its variables tree.
- Conditions are covered on function and line breakpoints (`nc-funcbreak`,
  `nc-breakpoint`); `hitCondition` and logpoints by `gates` since 2026-09-28 ("Hit counts
  and logpoints in the harness" above). A logpoint's line is recorded once the run is over,
  as one `console` list, so *which stop* it was written between is not captured, only the
  order of the lines. `stepInTargets`, multi-thread and multi-process are not covered at
  all.
- Expansion is capped at 50 children and the scenario's `variables_depth`, so paging is
  observed at the boundary rather than exhaustively.
- The end-to-end path (capture → normalise → diff → triage → exit code) is proven on real
  captures. The differ and the capture's stop loop have automated negative controls; there
  is still no test that injects a divergence through a live adapter.
- **The stack below an async continuation is nondeterministic, and `stepping`'s runtime
  axis is adjudicated by value, so it flakes.** At the `call_async` stop netcoredbg on
  .NET 10 sometimes resumes the continuation inline (`Task.RunContinuations`, 12 frames)
  and .NET 9 comes back on a thread-pool worker (`WorkerThreadStart`, 5 frames); other
  runs take the same branch on both. Observed once in seven runs, only inside a full-suite
  run rather than in five consecutive runs of `stepping` alone — so it is load-sensitive.
  All 72 of the blessed runtime-axis divergences in that scenario are in this one region
  and are keyed on frame *values*, which is why the other branch arrived as 24 untriaged
  divergences rather than matching. **Quarantined as `flaky` by two name-scoped rules** on
  `System.Threading.*` and `System.Runtime.*` frames, scoped to the runtime pairing. The
  boundary is deliberate: the frames of the program under test stay value-checked, so a
  real divergence in the code being debugged is still visible, and only runtime plumbing is
  quarantined. Entries are looked up before rules, so the common branch keeps its precise
  judgement and the rule only catches the alternate one. The frame *count* (`12 items` vs
  `5`) is deliberately left uncovered — a name pattern cannot express it, so when the race
  hits it still surfaces once per affected stop, the same design as the sharpdbg stray-stop
  flake. `tests/test_diffing.py` pins all of that, in both directions.
- No CI matrix yet (§6.4), though the platform half of it is now demonstrated rather than
  assumed: the same suite, oracles and adjudications run on macOS/arm64.
- **The platform axis is exercised but not yet *diffed*.** Running the suite on macOS
  proves the arms behave the same there and that a judgement travels; it does not compare
  a macOS capture against a Windows one. Two debuggers that both change behaviour on a
  platform would still agree, and this would not notice. `crossdiff` and the archives
  exist now (`captures-win` on the office box, `captures-osx-arm64.zip` on the Mac); the
  pairing has still not been run on real captures from two machines, and one archive has
  to be carried to the other. One such difference was caught without it, by a re-opened
  count entry: netcoredbg lists one frame fewer in a pool thread's stack on macOS.
