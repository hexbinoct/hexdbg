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
```

Exit code 0 = no untriaged divergences, 1 = triage needed, 2 = an arm was unavailable.

`tools/get_netcoredbg.py` and `tools/get_sharpdbg.py` (repo root) restore the two oracles
if they are missing.

## Layout

```
difftest/dapclient.py   minimal DAP client: framing, request/response, event waiting
difftest/adapters.py    one class per debugger under test; netcoredbg and sharpdbg
difftest/capture.py     drive one adapter through one scenario, record everything
difftest/normalize.py   strip what two correct debuggers may legitimately disagree about
difftest/diffing.py     structural diff, fingerprints, adjudication store
difftest/run.py         CLI
corpus/                 test programs, one project per shape-family
scenarios/              what to run and what to ask
scenarios/adjudications/  recorded judgements: fingerprints and path rules
tests/                  negative controls for the differ itself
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

Breakpoints are placed by `// BREAK: name` markers in the source and referred to by name
from the scenario. Hardcoded line numbers are a silent-failure mode: edit the program, the
scenario stops somewhere else, and the diff comes back empty and green for the wrong
reason. A scenario may also declare `stops` when a breakpoint is hit more than once.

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

When our engine lands it becomes a fourth arm and, again, nothing else here changes.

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

The same discipline is already in this project's history: the S0 spike was unblocked by
running a control experiment rather than reasoning about a fifth hypothesis.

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

Triage is per-class work — one cause, one note, one verdict — so `--accept` takes
`--accept-only GLOB` to record just the divergences matching a pattern, `--verdict` to say
which verdict, and `--as-rule` to write one rule instead of an entry per divergence.
Accepting a whole run under a single note is how a real divergence gets buried under a
plausible sentence.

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

`frames` is deliberately *not* in that set: a frame's `name` is a rendered display string,
not an identity, and two correct debuggers format it differently (`Basics.dll!` prefixes,
full parameter lists). Aligning on it would stop the frame's `line`, `column` and `source`
being compared at all. `tests/test_diffing.py` holds a control for exactly that.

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

## Findings

All six scenarios are green across all three arms. Everything below is either baseline
behaviour the arms agree on, or a recorded judgement.

### netcoredbg 3.2.0-1092 vs sharpdbg `c182eb2` (both on .NET 10)

441 divergences, all adjudicated: 197 `gap`, 244 `expected`. The headlines:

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

## Known limits

- Two adapters exist. That is enough to make a divergence informative but not enough to
  adjudicate one: where the arms disagree there is no majority, only two opinions and a
  judgement call recorded in a file. Several `gap` notes say which arm looks right and
  why; none of them is proof.
- 197 divergences are recorded as `gap` — real differences, deliberately not blessed. A
  green run means every divergence has been *looked at*, not that the debuggers agree.
- Stepping, `stepInTargets`, conditional breakpoints, logpoints, multi-thread and
  multi-process are not covered at all. ROADMAP §6.3's netcoredbg suite port is the
  largest remaining mechanical task in Phase 0.
- Expansion is capped at 50 children and the scenario's `variables_depth`, so paging is
  observed at the boundary rather than exhaustively.
- The end-to-end path (capture → normalise → diff → triage → exit code) is proven on real
  captures, but only the differ itself has automated negative controls; there is no test
  that injects a divergence through a live adapter.
- No CI matrix yet (§6.4).
