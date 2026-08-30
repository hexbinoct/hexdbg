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
python -m difftest.run scenarios/basics.json
python -m difftest.run scenarios/basics.json --dump /tmp/caps     # full captures as json
python -m difftest.run scenarios/basics.json --accept "why this difference is fine"
python tests/test_diffing.py                                      # negative controls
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
corpus/                 test programs (ROADMAP 6.2 lists what this grows into)
scenarios/              what to run and what to ask
scenarios/adjudications/  recorded judgements, one per divergence fingerprint
tests/                  negative controls for the differ itself
```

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

## First findings

Recorded from the opening `basics` scenario, netcoredbg 3.2.0-1092:

- **`numbers.Length` fails to evaluate** — *"The name 'numbers.Length' does not exist in
  the current context"* — while `numbers[2]` returns `4` and `names.Count` returns `2`. So
  indexing an array works and a property on a class works, but `.Length` on an array local
  does not resolve. This is baseline behaviour, not a divergence: both arms agree, so the
  harness is silent about it. It becomes a divergence the moment an arm gets it right, and
  it is a concrete instance of the expression-evaluator gap in ROADMAP §4B.
- Locals expand into implementation internals (`List<string>` shows `_items`, `_size`,
  `_version` alongside `Count`). That is what ROADMAP §4C / Phase 2 exists to fix —
  `DebuggerDisplay` and collection views — and it is now measurable rather than asserted.
- `setBreakpoints` answers `verified: false` with *"pending and will be resolved when
  debugging starts"*, because it is sent before `launch` completes. Captured deliberately:
  breakpoint resolution is one of the things §6.1 wants diffed.

## Known limits

- One adapter exists so far, so today's diff is across runtimes rather than across
  debuggers. The machinery is the same either way, but it has not yet been exercised
  against two genuinely different implementations.
- Collection paging, `stepInTargets`, exception scenarios and stepping are not covered
  yet; the corpus is one program. ROADMAP §6.2 lists the intended spread and §6.3 the
  netcoredbg suite port, which is the largest mechanical task in Phase 0.
- The end-to-end path (capture → normalise → diff → triage → exit code) is proven on real
  captures, but only the differ itself has automated negative controls; there is no test
  that injects a divergence through a live adapter.
- No CI matrix yet (§6.4).
