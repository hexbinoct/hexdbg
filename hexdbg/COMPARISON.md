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

Two runs, in this order and then the reverse; the second shown (the first agreed within noise).

| | hexdbg | netcoredbg | sharpdbg |
|---|---:|---:|---:|
| launch to first breakpoint stop, ms | **56** | 135 | 686 |
| `stackTrace`, ms (median) | **0.16** | 0.57 | 0.94 |
| `scopes` + Locals, ms (median) | **0.64** | 1.64 | 24.22 |
| step over + top frame, ms (median) | **2.11** | 3.04 | 3.58 |
| conditional breakpoint hit 10,000 times, s | **12.9** | 17.7 | 30.8 |
| adapter memory at the first stop, MB (peak RSS) | **28** | 63 | 230 |
| adapter memory after the 10,000 hits, MB | **28** | 279 | 295 |
| `numbers[2]`, ms (median) | **0.20** | 0.89 | 3.58 |
| `chain.Next.Name`, ms | **0.29** | 0.81 | 3.42 |
| `text.Length`, ms | **0.35** | refused | 5.50 |
| `numbers.Length * 2 + 1`, ms | **0.23** | refused | 3.32 |

**Re-measured 2026-11-01** on `909f2d1` (the same container shape, .NET 10.0.13; the oracles'
pins unchanged), the second of two runs, which agreed with the first within noise.
`tools/bench_ready.py` cannot read a boot log on Linux (UNKNOWN); nothing else ran. An earlier
measurement the same day, on `5816c05`, had hexdbg's chain evaluates 2-3x slower than on
2026-10-25 (`chain.Next.Name` 0.96 ms, behind netcoredbg's): **a regression, bisected to `632dd34`**
(2026-10-26, member lookup by the static type, whose interface check ran before every chain walk
and decoded every earlier local's type to find one slot) and fixed (`b33b0fe`, `fd472fb`; A/B over
20 interleaved sessions per build, `bench_adapters.py --hexdbg A=... --hexdbg B=...`).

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
measured: a first stop in under half netcoredbg's time and a twelfth of sharpdbg's; round trips 1.4
to 4.5 times faster than netcoredbg's and 1.7 to 38 times faster than sharpdbg's; under half netcoredbg's
memory at the first stop and a tenth after 10,000 conditional hits, an eighth of sharpdbg's.

**Behind** on hot reload (netcoredbg has it), on mixed native debugging and other protocols
(netcoredbg), on maturity and real-world use (both), and on platform reach as tested: tonight's
work ran on linux-x64 only. Within the evaluator, sharpdbg -- running the real compiler and
the program's own code -- can answer some shapes hexdbg refuses (`ToList()` over a `Where`,
`typeof`), at the price of running code in the program for each.

**Not measured here:** large real-world applications (big stacks, many threads, many modules),
attach to a long-running service, macOS and Windows, and agreement itself -- which is what
`difftest` measures, scenario by scenario, and records in `difftest/README.md`.
