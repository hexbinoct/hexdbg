# hexdbg, netcoredbg and sharpdbg, compared (2026-10-25; efficiency re-measured and Jellyfin measured 2026-11-01; calls made in the program and the async step on an ASP.NET stand-in, 2026-11-02; everything on linux-x64 re-measured 2026-12-10)

Measured, not recalled. Efficiency and the advertised protocol surface come from
`difftest/tools/bench_adapters.py` (rerun it; the first launch on a cold machine is slower for
everyone); behaviour comes from `difftest/`, which diffs the three on the same programs and records
a verdict for every disagreement (46 scenarios). What each project *has* beyond what was run is
from ROADMAP §1 and §3, read from their sources on 2026-08-30, and says so.

**Builds compared.** hexdbg at `c7215c9` (release build, funcEval `onRequest`); netcoredbg
3.2.0-1092 (Samsung's release, `tools/get_netcoredbg.py`); sharpdbg at `293d77f` (2026-09-02,
`tools/get_sharpdbg.py` -- sharpdbg moves daily, so upstream is likely ahead of this pin). On
linux-x64 (a 4-core, 15 GB cloud container, .NET 10.0.12), the program run under .NET 10.

## Re-measured 2026-12-10 (read this first; the sections below are the record it updates)

### Again the same evening: sharpdbg at `c726bb2`, hexdbg with outermost escalation (read this before the rest of the section)

Two things changed after the measurements below were taken, both the user's decisions: the
sharpdbg oracle was re-pinned to upstream's 2026-12-07 commit (`c726bb2`, 142 commits on, built
with .NET SDK 11; the programs still run on .NET 10.0.13), and hexdbg's escalation makes the
outermost eligible frame (`EVALUATOR.md`, "Taken 2026-12-10: outermost escalation"). netcoredbg
is the same build. Same box, quiet; each tool run as before. **Where a figure here and one
below disagree, this one is current.**

**Corpus efficiency** (`bench_adapters.py`, the second of two runs; the first was the
cold one after the box restarted):

| | hexdbg | netcoredbg | sharpdbg `c726bb2` | sharpdbg `293d77f`, this morning |
|---|---:|---:|---:|---:|
| launch to first stop, ms | 34 | 107 | 313 | 584 |
| `stackTrace`, ms | 0.14 | 0.35 | 0.29 | 1.12 |
| `scopes` + Locals, ms | 0.57 | 0.91 | 2.47 | 14.9 |
| step over, ms | 1.2 | 1.7 | 1.6 | 3.0 |
| 10,000 conditional hits, s | 7.3 | 9.6 | 22.7 | 25.1 |
| RSS at the first stop / after the hits, MB | 27 / 27 | 63 / 285 | 179 / 335 | 227 / 371 |
| `numbers[2]`, ms | 0.18 | 0.40 | 1.16 | 2.05 |
| `chain.Next.Name`, ms | 0.27 | 0.32 | 1.56 | 3.31 |
| `text.Length`, ms | 0.23 | refused | 2.56 | 4.6 |
| `numbers.Length * 2 + 1`, ms | 0.19 | refused | 1.13 | 2.82 |

**sharpdbg is faster than its September build on every row: about twice on most, four times
on `stackTrace`, six on listing locals, and barely on the 10,000 hits.** hexdbg is still ahead on every row, by less: a first stop in a ninth of
sharpdbg's time (was a tenth), round trips 1.3 to 11 times faster (was 1.7 to 38). hexdbg's
and netcoredbg's own figures moved only by run-to-run noise (this morning's 58 ms first stop
against 34 now is the box, not the engine).

**Capabilities advertised: hexdbg 29, netcoredbg 10, sharpdbg 14** (was 8). sharpdbg added
`setVariable`, logpoints, `gotoTargets`, `breakpointLocations`, `modules` and
single-thread execution requests. So "only hexdbg, of the three" in "Protocol surface" below
now holds for: completions, delayed stack loading, disassembly, instruction breakpoints, loaded
sources, read and write memory, restart and restart frame, `setExpression` (netcoredbg too),
step-in targets, stepping granularity, value formatting, variable paging. In "Behaviour" below,
sharpdbg's "Set next statement" is now advertised (not exercised by the suite), and its six
`DebuggerDisplay` defects (sharpdbg#51) are fixed upstream.

**An evaluate that makes a call** (`bench_web.py`, 9 round trips, `repl`; ms, median):

| | hexdbg this morning | hexdbg now | netcoredbg | sharpdbg `c726bb2` |
|---|---:|---:|---:|---:|
| `_appHost.HttpPort` | 9.3 | **3.9** | 3.4 | 3.3 |
| `_appHost.FriendlyName` | 8.0 | 6.5 | 3.4 | 3.1 |
| `_appHost.ApplicationVersion.Major` | 3.4 | 2.9 | 5.2 | 3.5 |
| `Request.Path.Value` | 2.5 | 2.4 | 8.3 | 4.4 |
| `HttpContext.Request.Headers.Count` | 12.6 | 12.3 | 10.0 | throws `TypeLoadException` |
| `Request.Headers.Any()` | 13.9 | 12.1 | 18.4 (answers an exception) | 4.8 |
| `Request.Headers.First().Key` | 15.5 | **8.1** | refused | 5.6 |
| `Environment.MachineName` | 8.4 | 5.0 | refused | 2.7 |

Every value two arms answered is the same. Outermost escalation halves the two rows whose
cost was an inner call made and then enclosed (`HttpPort`: one call, `AppHost.get_HttpPort`,
where there were two), and **the reference count it used to leak in the program is no longer
leaked** (`_refCount` 1 before and 1 after three evaluations; it read 1 -> 4).
`Environment.MachineName` is still two calls (`Interop.Sys.SetErrNo` at the leaf, then
`get_MachineName` whole): the case the change does not cover. **sharpdbg is the fastest arm on
five of the eight rows** and wrong on one; hexdbg is fastest on two (`ApplicationVersion.Major`,
`Request.Path.Value`, both interpreted with no call) and is the only arm that answers all
eight. The `Headers` rows are where hexdbg is slowest: 12 ms against sharpdbg's 5.

**The async step** (`bench_web.py --steps`, eight step-overs, median ms; two runs): hexdbg 9.0
and 7.2, netcoredbg 10.1 and 8.3, sharpdbg 5.8 and 5.9. Noisier than this morning's run (each
arm has one or two steps of 30 to 120 ms among the eight); sharpdbg completed both runs.

**Agreement.** The whole suite is green with both changes, 46 of 46 live. The netcoredbg-vs-sharpdbg
pairing gained 1,049 judged entries (851 `gap`, 198 `expected`, 65 causes; `difftest/README.md`,
"sharpdbg `c726bb2`: 142 commits, and what they moved"), and the tally table below predates
them: its sharpdbg row counts entries of both pins, most of the old pin's now matching nothing.
What the re-pin shows about hexdbg: **four places where sharpdbg is now ahead** -- a `double?`
set from a type with an implicit operator (C# accepts it; hexdbg refuses), compiler diagnostics
in a refused set, a tuple's elements rendered as values, the innermost exception's message in
`exceptionInfo` -- and sixteen new sharpdbg defects where hexdbg is right
(`difftest/upstream-drafts-2026-12-10.md`), the worst of them a `setVariable` that writes 254
for -2 and reports success.

**2026-12-11, the `Isa.IsSupported` family in** (`EVALUATOR.md`): `HttpContext.Request.Headers.Count`
12.3 -> **3.7** ms and `Request.Headers.Any()` 12.1 -> **3.6**, now the fastest of the three arms
(netcoredbg 9.8 and 22.8, sharpdbg 8.0 and 7.1 in the same, noisier run); `_appHost.FriendlyName`
6.5 -> **8.7**, slower, one more call made (a leaf call later enclosed; `NEXT.md`). The other rows
make the same calls as above.

### This morning's measurements (sharpdbg `293d77f`, hexdbg before outermost escalation)

hexdbg at `1148883` (the engine is `4777529`'s code), netcoredbg 3.2.0-1092, sharpdbg `293d77f`;
linux-x64, a quiet 4-core cloud box, .NET 10.0.13. Each tool run as its section below says.

**The oracles' pins.** netcoredbg 3.2.0-1092 is still Samsung's newest release. **sharpdbg
upstream is 142 commits past the pin** (`c726bb2`, 2026-12-07) and has added, among other things,
`modules` and `breakpointLocations` requests: every sharpdbg figure here is the September build's,
and its "8 capabilities" is no longer upstream's count. Not re-pinned (a re-pin re-opens its
entries; `tools/get_sharpdbg.py`).

**Corpus efficiency** (`bench_adapters.py`, the second of two runs), hexdbg / netcoredbg /
sharpdbg: first stop 58 / 109 / 584 ms; `stackTrace` 0.26 / 0.37 / 1.12; `scopes` + Locals 0.63 /
0.91 / 14.9; step over 1.4 / 2.3 / 3.0; 10,000 conditional hits 8.8 / 12.7 / 25.1 s; RSS 27 / 63 /
227 MB, and 27 / 285 / 371 after the hits; `numbers[2]` 0.20 / 0.39 / 2.05; `chain.Next.Name` 0.29
/ 0.40 / 3.31; `text.Length` 0.29 / refused / 4.6; `numbers.Length * 2 + 1` 0.23 / refused / 2.82.
No row moved against hexdbg. Capabilities 29 / 10 / 8, unchanged.

**An evaluate that makes a call** (`bench_web.py`, 9 round trips, `repl`; ms, median):

| | hexdbg 2026-11-02 | hexdbg now | netcoredbg | sharpdbg |
|---|---:|---:|---:|---:|
| `_appHost.HttpPort` | 9.2 | 9.3 | 3.9 | 4.4 |
| `_appHost.FriendlyName` | 4.3 | **8.0** | 3.4 | 4.2 |
| `_appHost.ApplicationVersion.Major` | 3.1 | 3.4 | 5.1 | 5.4 |
| `Request.Path.Value` | 5.3 | **2.5** | 7.9 | 6.2 |
| `HttpContext.Request.Headers.Count` | 13.0 | 12.6 | 10.9 | throws `TypeLoadException` |
| `Request.Headers.Any()` | 16.2 | 13.9 | 23.6 (answers an exception) | 6.4 |
| `Request.Headers.First().Key` | 18.8 | 15.5 | refused | 9.4 |
| `Environment.MachineName` | 5.4 | **8.4** | refused | 3.3 |

Every value two arms answered is the same. **Two rows are slower than on 2026-11-02, and the
cause is the pointer walls** (2026-11-13): `Environment.MachineName` used to stop at
`Interop.Sys.GetHostName`'s `stackalloc` and make that one call; `localloc` is interpreted now,
so the evaluation goes on to `Interop.Sys.SetErrNo`, makes it, meets the P/Invoke with a pointer
it cannot hand over and then makes `GetHostName` whole after all -- two calls and three rounds
where there was one and two (`HEXDBG_TRACE`). `FriendlyName` reaches the same code. The price
EVALUATOR.md's "three pointer walls" entry records for offers, seen here as time; the parked
outermost-escalation patch (`wip/outermost-escalation-2026-11-02`) is the kind of change that
removes it. `Request.Path.Value` is faster for the same reason turned round: it is interpreted
all the way and makes no call.

**The async step** (`bench_web.py --steps`, eight step-overs, median ms; two runs): hexdbg 8.5
and 13.0, netcoredbg 5.0, sharpdbg 6.4 and 8.3. Still the row hexdbg is behind on, for the
"returned" rows' reason below. In the first run sharpdbg got no stop within 60 s on one step and
the tool died; alone, and again beside hexdbg, it ran clean.

**Agreement** (the whole suite of 2026-12-10, 46 scenarios, every row judged; the side a `gap`
is recorded against is read from the notes' wording, so the split is approximate):

| pairing | scenarios | `expected` | `gap` | recorded against |
|---|---:|---:|---:|---|
| netcoredbg vs hexdbg (`onRequest`) | 46 | 3,176 | 1,439 | netcoredbg ~1,225, hexdbg ~111, both 24, not named 79 |
| netcoredbg vs hexdbg (`always`) | 19 | 989 | 1,451 | netcoredbg ~1,173, hexdbg ~163, both 40, not named 75 |
| netcoredbg vs sharpdbg | 46 | 1,134 | 4,547 | sharpdbg ~1,007, netcoredbg ~454, not named ~3,000 (paging hints, rendering, wording) |

hexdbg is not diffed against sharpdbg directly: netcoredbg is every pairing's base. **What is
recorded against hexdbg**, by count: `graphs`' reflection internals (a `RuntimeMethodInfo`'s
members and counts, 57 rows, 100 more under `always`), an error that carries no CS code where
netcoredbg's does (36), a refusal less specific than netcoredbg's (10), `StackTrace` left as an
offer under `always` (4), an indexer row, two extension-method bindings and one lambda refusal.
**Against netcoredbg**, the large classes are the ones in "Behaviour" below (no display
attributes, raw collections, no lambdas, expressions it cannot parse, `error: 0xADDR`), and since
2026-12-10 its 32-bit `nint`/`nuint`.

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

**Re-measured 2026-11-02** on `5a66898` (after the evaluator's scans were cached; one run, the
box quiet, .NET 10.0.13, the oracles' pins unchanged), hexdbg / netcoredbg / sharpdbg: first stop
47 / 105 / 496 ms; `stackTrace` 0.16 / 0.5 / 0.62; `scopes` + Locals 0.63 / 0.94 / 15.5; step
over 2.23 / 2.13 / 2.29 (level, within noise); 10,000 conditional hits 8.8 / 10.9 / 24.9 s; RSS
28 / 63 / 230 MB, and 27 / 285 / 376 after the hits; `numbers[2]` 0.20 / 0.34 / 2.35;
`chain.Next.Name` 0.28 / 0.45 / 2.65; `text.Length` 0.27 / refused / 4.2; `numbers.Length * 2 +
1` 0.24 / refused / 2.59. No row moved against hexdbg.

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

## On a real application: Jellyfin (2026-11-01)

The numbers above are small corpus programs. This is the same three debuggers on
[Jellyfin](https://github.com/jellyfin/jellyfin) (`a46fa4559d`, master of 2026-11-01): an
ASP.NET Core media server with EF Core on SQLite, about 30 projects, 239 modules loaded by the
time it serves, async throughout. Debug build, net10.0, on macOS arm64 (.NET 10.0.11); hexdbg at
`a9f4a9f`, the oracles at the pins above. Measured by `difftest/tools/bench_project.py` (rerun it:
`python3 difftest/tools/bench_project.py --jellyfin DIR --out-dir DIR`; its docstring says how):
launch to a breakpoint in `Program.StartApp`, ten async step-overs there, startup under the
debugger, breakpoints set in five cold files across five assemblies, then a `curl` to
`/System/Info/Public` stopping in `SystemController.GetPublicSystemInfo`, 85 frames deep. Two runs,
arm order reversed between them; the second shown (the first agreed within a few percent).

| | hexdbg | netcoredbg | sharpdbg |
|---|---:|---:|---:|
| launch to first stop, ms | **692** | 710 | 877 |
| step over + top frame in an async method, ms (median of 10) | 8.7 | 7.5 | **4.7** |
| startup to serving, under the debugger, s | 5.2 | 5.2 | **4.4** |
| `setBreakpoints` in 5 cold files, 5 assemblies, ms / verified | **1.0** / 5 of 5 | 1.1 / 5 of 5 | 2.6 / 5 of 5 |
| request to the controller stop, ms | 43 | 233 | **11** |
| `stackTrace`, full depth, ms (frames) | **0.18** (85) | 0.76 (65) | 2.23 (88) |
| `stackTrace`, 20 levels, ms | **0.08** | 0.38 | 0.27 |
| `threads`, ms (18 threads) | 0.96 | 1.06 | **0.19** |
| `scopes` + Locals, ms | 0.36 | **0.31** | 0.40 |
| expand the controller (`this`, 20 members), ms | **19** | 22 | 510 |
| expand its application host (33 members), ms | **19** | 64 | 942 |
| expand a 7-member service, ms | 1.9 | **0.6** | 42 |
| evaluate a field/property chain (`_appHost.HttpPort`, `.ApplicationVersion.Major`, ...), ms | **0.56-0.70** | 33-36 | 33-35 |
| `_controllerContext.HttpContext.Request.Path.Value`, ms | **7.0** | 42 | 35 |
| an evaluate that runs code in the program (REPL): `Request.Path.Value`, ms | 49 | 38 | **34** |
| ... `HttpContext.Request.Headers.Count`, ms | 115 | **42** | threw `TypeLoadException` |
| ... a property that calls the OS (`FriendlyName`), ms | 116 | 34 | **33** |
| adapter memory at the first stop / peak, MB | **41** / **109** | 57 / 131 | 89 / 400 |
| `disconnect`, terminating the debuggee, ms | 74 | 48 | **32** |

**Agreement.** All three stepped to the same ten lines, verified every breakpoint, and every value
two of them answered was the same. No arm hung, crashed or timed out in either run. netcoredbg
lists 65 frames to the others' 85-88 (it drops the async-builder frames); sharpdbg throws
`TypeLoadException` on `HttpContext.Request.Headers.Count`, which the other two answer `3`.
Under its default `funcEval: onRequest`, hexdbg's *watch* never runs code in the program: an
expression that needs a call is offered as a lazy row naming the call, and the REPL (or expanding
the row) makes it. That is the contract, and why the watch column is not in this table.

**Found here, and fixed before these numbers were taken** (`a9f4a9f`): every property an ASP.NET
controller inherits from `ControllerBase` -- `Request`, `HttpContext`, `ModelState`, `User` -- was
refused, because the property search stopped at a base class in another assembly; and a bare
property name was not looked up in a method's frame at all. Both now answer (`Request` renders
through ASP.NET's own `[DebuggerDisplay]`, `GET http://.../System/Info/Public HTTP/1.1`).
**Found next, and fixed after these numbers were taken:** `Request.Headers.Any()` was refused as
ambiguous among three *internal* EF Core extensions, and `Headers.Where(h => ...)` could not
infer its type argument -- nor could any LINQ call over a `Dictionary` (`KeyValuePair<K, V>` was
not inferred). Both now bind as C# does: `Request.Headers.Any()` answers `true`, as both oracles
do. Fixing them exposed an older **wrong answer**: `Request.Headers.Last().Key` answered `null`
(the program's answer is `"User-Agent"`), because the evaluator re-read Kestrel's enumerator after
calls it had made in the program had moved it on. That is refused now, by name. **Still refused
where an oracle answers:** `Request.Headers.Where(h => ...).Count()` and any other walk past the
first header that reads each one (sharpdbg answers `1`, netcoredbg cannot parse a lambda);
`First()`, `Skip(n).First()` and `Any()` answer.

**What it says.** hexdbg is fastest wherever it can read or interpret instead of running code:
stacks 4-12 times faster, object expansion up to 50 times faster than sharpdbg, a field or getter
chain about 50 times faster than either oracle, and the least memory. It is **behind** where code
has to run in the program -- an evaluate that makes a call costs it about three times the
oracles' -- and on async stepping (8.7 ms a step against 4.7-7.5), neither of which the corpus
showed. One application, one machine, a Debug build: read it as a first real-world data point.

### An evaluate that makes a call, after the 2026-11-02 fix (an ASP.NET stand-in)

Jellyfin's "about three times the oracles" for an evaluate that makes a call turned out to be
the evaluator's own scans, which grow with the application (EVALUATOR.md, "speed on a real
application"), not the calls. Jellyfin could not be built on the cloud box that fixed it, so
`difftest/tools/bench_web.py` stands in: a small ASP.NET controller app with Jellyfin's
`SystemController` shape, stopped in a request, each expression timed 9 times (`repl`; ms,
median). linux-x64, .NET 10.0.13, a quiet 4-core box; "before" is the tree just before the fix
(`451109e`), "after" `5a66898`; the oracles at the pins above.

| | hexdbg before | hexdbg after | netcoredbg | sharpdbg |
|---|---:|---:|---:|---:|
| `_appHost.HttpPort` | 23.4 | 9.2 | 4.1 | 4.9 |
| `_appHost.FriendlyName` | 11.3 | 4.3 | 3.5 | 4.6 |
| `_appHost.ApplicationVersion.Major` | 5.5 | 3.1 | 5.0 | 5.6 |
| `Request.Path.Value` | 12.8 | 5.3 | 6.8 | 5.7 |
| `HttpContext.Request.Headers.Count` | 42.1 | 13.0 | 9.8 | throws `TypeLoadException` |
| `Request.Headers.Any()` | 105.9 | 16.2 | 18.8 (answers an exception) | 6.6 |
| `Request.Headers.First().Key` | 117.0 | 18.8 | refused | 11.3 |
| `Environment.MachineName` | 24.9 | 5.4 | refused | 4.9 |

hexdbg is now level with the oracles to about twice them where a call is made, and ahead where
it can interpret more of the way. What is left per call is the stack re-walk after it (the
runtime's unwind) and the replay: an expression that needs n calls is interpreted n+1 times, up
to each call, where an oracle makes the outermost getter at once. Not re-measured on Jellyfin.

**The async step, found the same day** (`bench_web.py --steps`: eight step-overs through an
async action with three awaits, every arm landing on the same lines): hexdbg 8.0-9.5 ms a step
(median), netcoredbg 6.7, sharpdbg 7.6. The difference is one feature, measured by switching it
off in a throwaway build: **the "returned" rows** (`returns.rs`, VS's "`Square` returned" in
Locals after a step over) put a breakpoint after every call on the stepped line, and each call
is one more stop-and-continue of the program -- 5.4-6.5 ms a step without them, level with the
oracles. The adapter's own CPU is ~1.5 ms a step either way (callgrind). Jellyfin's async step
(8.6-10.6 ms against 5.2-7.2) is the same shape. Whether to offer a switch is the user's call.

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
statement, restart frame, step-in targets, instruction stepping), and on every corpus efficiency
row measured: a first stop in under half netcoredbg's time and a twelfth of sharpdbg's; round trips 1.4
to 4.5 times faster than netcoredbg's and 1.7 to 38 times faster than sharpdbg's; under half netcoredbg's
memory at the first stop and a tenth after 10,000 conditional hits, an eighth of sharpdbg's.

**Behind** on hot reload (netcoredbg has it), on mixed native debugging and other protocols
(netcoredbg), on maturity and real-world use (both), and -- on Jellyfin, not on the corpus -- on
evaluates that run code in the program (about three times the oracles' cost) and on async
stepping. Platform reach as tested: linux-x64, macOS arm64 (since 2026-11-01) and Windows x64 (the
difftest suite), not the efficiency table above, which is linux-x64. Within the evaluator, sharpdbg -- running the real compiler and
the program's own code -- can answer some shapes hexdbg refuses (`ToList()` over a `Where`,
`typeof`), at the price of running code in the program for each.

**Not measured here:** real applications beyond Jellyfin (one, above), attach to a long-running
service, the efficiency table on macOS and Windows, and agreement itself -- which is what
`difftest` measures, scenario by scenario, and records in `difftest/README.md`.
