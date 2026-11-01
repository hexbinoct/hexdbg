# hexdbg, netcoredbg and sharpdbg, compared (2026-10-25; efficiency re-measured 2026-11-01)

Measured, not recalled. Efficiency and the advertised protocol surface come from
`difftest/tools/bench_adapters.py` (rerun it; the first launch on a cold machine is slower for
everyone); behaviour comes from `difftest/`, which diffs the three on the same programs and records
a verdict for every disagreement (46 scenarios). What each project *has* beyond what was run is
from ROADMAP §1 and §3, read from their sources on 2026-08-30, and says so.

**Builds compared.** hexdbg at `c7215c9` (release build, funcEval `onRequest`); netcoredbg
3.2.0-1092 (Samsung's release, `tools/get_netcoredbg.py`); sharpdbg at `293d77f` (2026-09-02,
`tools/get_sharpdbg.py` -- sharpdbg moves daily, so upstream is likely ahead of this pin). On
linux-x64 (a 4-core, 15 GB cloud container, .NET 10.0.12), the program run under .NET 10.

## Efficiency

Two runs, in this order and then the reverse; the second shown (the first agreed within noise on 2026-10-25; see below for 2026-11-01).

| | hexdbg | netcoredbg | sharpdbg |
|---|---:|---:|---:|
| launch to first breakpoint stop, ms | **53** | 138 | 694 |
| `stackTrace`, ms (median) | **0.33** | 0.82 | 1.2 |
| `scopes` + Locals, ms (median) | **1.43** | 1.74 | 24.54 |
| step over + top frame, ms (median) | **2.33** | 3.04 | 3.47 |
| conditional breakpoint hit 10,000 times, s | **13.3** | 17.86 | 30.12 |
| adapter memory at the first stop, MB (peak RSS) | **27** | 63 | 230 |
| adapter memory after the 10,000 hits, MB | **28** | 279 | 292 |
| `numbers[2]`, ms (median) | **0.47** | 0.76 | 2.71 |
| `chain.Next.Name`, ms | 0.96 | **0.84** | 3.67 |
| `text.Length`, ms | **0.93** | refused | 6.71 |
| `numbers.Length * 2 + 1`, ms | **0.58** | refused | 2.81 |

**Re-measured 2026-11-01** on `5816c05` (the same container shape, .NET 10.0.13; the oracles'
pins unchanged), second of two runs as before. `tools/bench_ready.py` cannot read a boot log on
Linux (UNKNOWN); nothing else ran. **hexdbg's evaluate rows moved against 2026-10-25** (then:
`chain.Next.Name` 0.54, `text.Length` 0.66, `stackTrace` 0.19, `numbers[2]` 0.34): the first run
read 0.67 / 1.21 / 0.23 / 0.23, so run-to-run noise on these sub-millisecond rows is of the same
size as the move, but both runs sit above the old figures, and `chain.Next.Name` now trails
netcoredbg's. Not yet explained; a bisect between `c7215c9` and `5816c05` is queued (NEXT.md).

Read with care: these are small programs on one machine; a conditional breakpoint's cost is mostly
the runtime's (~0.6 ms of each hit is `ICorDebugThread::GetActiveFrame`, which every ICorDebug
debugger pays -- ROADMAP §4A), so no debugger can make that row much smaller; netcoredbg's and
sharpdbg's memory grows with the hits, hexdbg's does not. The cold first launch measured 921 ms
(hexdbg), 190 (netcoredbg), 2,402 (sharpdbg). netcoredbg refuses `text.Length` and
`numbers.Length * 2 + 1` ("The name 'text.Length' does not exist in the current context").

## Protocol surface (what each advertises in `initialize`)

hexdbg **29** capabilities (unchanged 2026-11-01), netcoredbg **10**, sharpdbg **8**. All three: conditional and function
breakpoints, exception filters with options, exception info, terminate. Only hexdbg, of the three:
breakpoint locations, cancel (netcoredbg too), completions, delayed stack loading, disassembly,
hovers (sharpdbg too), set next statement (`gotoTargets`), hit counts (sharpdbg too), instruction
breakpoints, loaded sources, logpoints, modules, read and write memory, restart and restart frame,
`setExpression`/`setVariable` (netcoredbg too), step-in targets, stepping granularity, value
formatting (hex), variable paging. An advertised capability is what VS Code puts in its UI; an
unadvertised one is not offered even where the code may exist.

## Behaviour (difftest, and what each project has)

| | hexdbg | netcoredbg | sharpdbg |
|---|---|---|---|
| How a value that needs code is computed | interpreted over the program's memory; code run in the program only under `funcEval` | runs it in the program (func-eval) | runs it in the program (func-eval) |
| `[DebuggerDisplay]` / `Browsable` / `TypeProxy` | yes (proxy under `funcEval`) | **none of the three** (measured, `shapes`) | yes (six rendering defects filed upstream, sharpdbg#51) |
| Collection views | ~20 types read from fields, no code run | raw internals (recorded `gap`) | via the proxies, by running them |
| Lambdas and LINQ in an expression | yes, interpreted, chains through intermediates | cannot parse a lambda | yes (Roslyn + func-eval) |
| Patterns, `switch`, interpolation, `nameof`, `default` | yes, checked against the C# compiler | none of them (from its source, ROADMAP §4B) | via Roslyn (not measured here) |
| Async call stacks (`[Async]` frames) | yes | no | yes |
| Set next statement / restart frame | yes / top frame | no | no |
| SourceLink / symbol servers | yes / yes, both opt-in | no SourceLink (ROADMAP §1) / not measured | not measured |
| `async void` user-unhandled stop | yes | misses it | misses it (wrong kind of stop) |
| Child processes, attach paused at startup | yes (Linux) | not measured | not measured |
| Hot reload / Edit and Continue | **no** | **yes** (from source) | no |
| Protocols | DAP, MCP (experimental) | DAP, GDB/MI, CLI | DAP |
| Mixed native + managed on Linux | no | **yes** (from source) | no |
| Maturity | new; no users yet; CI on our machines | years of releases; wrapped by most agent tools | daily development, one maintainer |

## Where hexdbg stands

**Ahead** on the protocol surface (three times the advertised capabilities), on presentation
(display attributes and collection views without running code), on what an expression can say
(lambdas, LINQ, patterns -- answered without side effects in the program), on control (set next
statement, restart frame, step-in targets, instruction stepping), and on every efficiency row
measured but one (`chain.Next.Name`, 0.96 ms against netcoredbg's 0.84 on 2026-11-01): a first stop
in under half netcoredbg's time and a thirteenth of sharpdbg's; other round trips 1.2 to 2.5 times
faster than netcoredbg's and 1.5 to 17 times faster than sharpdbg's; under half netcoredbg's
memory at the first stop and a tenth after 10,000 conditional hits, an eighth of sharpdbg's.

**Behind** on hot reload (netcoredbg has it), on mixed native debugging and other protocols
(netcoredbg), on maturity and real-world use (both), and on platform reach as tested: tonight's
work ran on linux-x64 only. Within the evaluator, sharpdbg -- running the real compiler and
the program's own code -- can answer some shapes hexdbg refuses (`Sum()` over an iterator, a
cast to `object`, `typeof`), at the price of running code in the program for each.

**Not measured here:** large real-world applications (big stacks, many threads, many modules),
attach to a long-running service, macOS and Windows, and agreement itself -- which is what
`difftest` measures, scenario by scenario, and records in `difftest/README.md`.
