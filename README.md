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
python -m difftest.run scenarios/basics.json --accept "why this difference is fine"
python tests/test_diffing.py                                  # negative controls
```

Exit code 0 = no untriaged divergences, 1 = triage needed, 2 = an arm was unavailable.

`tools/get_netcoredbg.py` (repo root) restores the oracle if it is missing.

## Layout

```
difftest/dapclient.py   minimal DAP client: framing, request/response, event waiting
difftest/adapters.py    one class per debugger under test; netcoredbg today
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

An **arm** is an (adapter, target-framework) pair. `scenarios/basics.json` currently diffs
netcoredbg against *itself* across net10.0 and net9.0.

That is deliberate. It is a real differential axis — runtime version genuinely changes
debugger-visible behaviour — and, more importantly, it lets the harness be built and proven
*before* our engine exists. When the engine lands it becomes a third arm and nothing else
here changes. sharpdbg slots in the same way: add a class to `adapters.py`.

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
  never be triaged away. Rules are written by hand, with a note saying why, because a broad
  pattern hides real divergences.

Divergence paths name what differed rather than just where it is:
`.stops[0].scopes[0:Locals].variables[1:person].children[0:EqualityContract].children[13:IsActualInterface].name`.
Elements are still compared *positionally* — ordering is part of what a debugger gets right
or wrong — the name is only added so a divergence is readable and rules are durable.

The glob matcher treats `*` as the only metacharacter. It is deliberately not `fnmatch`:
paths are full of brackets, `fnmatch` reads `[...]` as a character class, and a rule that
matches nothing looks exactly like a rule that is not needed. That trap is covered by a
negative control.

A verdict is free-form. `expected` means judged correct; `flaky` means quarantined as
timing noise and explicitly *not* blessed as correct — the runner prints those separately
so they cannot quietly become the norm (ROADMAP 6.4: "debugger tests are racy by nature").

## Findings

All six scenarios are green. Everything below is either baseline behaviour both arms agree
on, or a recorded judgement — netcoredbg 3.2.0-1092, .NET 10 vs .NET 9:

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

- One adapter exists so far, so today's diff is across runtimes rather than across
  debuggers. The machinery is the same either way, but it has not yet been exercised
  against two genuinely different implementations — which is the main reason the suite is
  green, and should not be mistaken for netcoredbg being verified correct.
- Stepping, `stepInTargets`, conditional breakpoints, logpoints, multi-thread and
  multi-process are not covered at all. ROADMAP §6.3's netcoredbg suite port is the
  largest remaining mechanical task in Phase 0.
- Expansion is capped at 50 children and the scenario's `variables_depth`, so paging is
  observed at the boundary rather than exhaustively.
- The end-to-end path (capture → normalise → diff → triage → exit code) is proven on real
  captures, but only the differ itself has automated negative controls; there is no test
  that injects a divergence through a live adapter.
- No CI matrix yet (§6.4).
