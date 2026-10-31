# Open .NET Debugger — Plan

Status: planning. Last revised 2026-08-30.
Previous revision kept at `ROADMAP.prev.md`.

---

## 0. Decision record

Decisions made, with the reasoning, so they don't get re-argued every month.

| # | Decision | Reasoning |
|---|---|---|
| D1 | **Own project.** Not a contribution to `sharpdbg`, not a PR stream into `netcoredbg`. | Velocity mismatch. The intended workflow is frontier-model-assisted development with freedom to rewrite any subsystem for performance. Pushing that volume into a one-maintainer repo is antisocial regardless of code quality, and negotiating it would cost more time than the code. |
| D2 | **Engine written fresh.** `netcoredbg` is an *oracle and test-corpus donor*, not a base. | D1 implies rewriting most of it anyway; inheriting 44k lines of C++ to fight is worse than starting clean. Its 95-dir test suite is the genuinely valuable part and is MIT. |
| D3 | **Targets: `win-x64`, `linux-x64`, `linux-arm64`, `osx-arm64`.** | Covers the real audience. `linux-arm64` is nearly free once `osx-arm64` works and covers Graviton / Ampere / Docker-on-Apple-Silicon. No 32-bit. No `osx-x64`. |
| D4 | **Differentiate by architecture, not by feature parity.** Agent-first engine (§5), not another DAP adapter for humans. | Feature-matching vsdbg is a race against a funded team. The in-process / batched / trace-collect design is something a DAP-over-stdio wrapper structurally cannot do. |
| D5 | **Phase 0 is a differential correctness harness**, ahead of any feature. | Model-written code cannot be manually reviewed at this volume. A debugger that reports a wrong value does not crash — it lies, and the wrong thing gets debugged for an hour. See §6. |

**Docker is a build and CI environment, not a target.** The Linux artifact is a
native `linux-x64` / `linux-arm64` binary. Debugging *inside* a container needs
`--cap-add=SYS_PTRACE` (plus `--security-opt seccomp=unconfined` for any native
interop mode) — document that on day one, it is the #1 support question.

**macOS arm64 carries a hidden cost — budget it in Phase 0, not Phase 8.**
~~An ICorDebug-based debugger on macOS needs the debuggee to carry `get-task-allow`, and
the debugger binary needs the `com.apple.security.cs.debugger` entitlement.~~ **Measured
2026-08-31 and mostly wrong — see §6.9.** Managed debugging needs neither: the CLR
debugger transport on macOS is a pair of 0600 FIFOs in `$TMPDIR`, so it is gated by
same-user file permissions and never calls `task_for_pid`. The entitlement, and
`DevToolsSecurity -enable`, are needed only for native or mixed-mode work that wants the
task port. What survives of this paragraph is the *distribution* half, which was never in
doubt: a hardened-runtime signature and notarization are still required to ship a binary
another person can run, and SIP still blocks `task_for_pid` against system-signed
processes. That is still the difference between "works on my Mac" and "works on a
user's Mac" — it is just a release problem, not an attach problem.

---

## 1. Landscape (verified 2026-08-30, read from the repos, not assumed)

| Project | Stack | State | Relevance |
|---|---|---|---|
| **vsdbg** (Microsoft) | closed | The quality bar | License permits use **only with Microsoft-branded tools** (VS, VS Code, VS for Mac). This restriction is the entire reason this project exists. |
| **Samsung/netcoredbg** | C++ 44k LOC + 2.8k C# | Mature, ~2 releases/yr, **no public CI**, wiki stale since 2018 | Oracle + test-corpus donor (D2). Strong: hot reload, native/managed interop on Linux, async stepper, JMC. Weak: no `DebuggerDisplay` / `TypeProxy`, no SourceLink, no set-next-statement, hand-rolled expression stack machine. |
| **MattParkerDev/sharpdbg** | C# / .NET 10, on ClrDebug | ~330★, 876 commits, daily activity, one maintainer | The closest thing to a competitor. Already ships `DebuggerDisplay`, `TypeProxy`, `Browsable`, collection paging, async synthetic frames. Author claims **lambdas in eval** work. Missing: EnC, remote debugging, native interop. |
| **lordmilko/ClrDebug** | C# | MIT, ~135★, one maintainer | Generated managed wrappers over ICorDebug / IMetaData / ISym / DAC / DbgEng / DIA. A *dependency* option, not a project affiliation. |
| **Draco.Debugger** | C# | Dormant; author: "filled with bugs since nobody uses it" | Third DAP implementation. Reference only. |
| **dbgshim** (`dotnet/diagnostics`) | C++ | MIT | The launch/attach shim everyone uses. Open source — the closed part was never the engine, it is the symbol / line-mapping / protocol layer above it. |

**Agent-facing wrappers — the space is crowded, and that is informative:**
`netcoredbg-mcp`, `magna-nz/aspnetcore-debugger-mcp`, `debugmcp/mcp-debugger`,
`debug-mcp` (v0.18.0, own domain, appears commercial), `decriptor/SharpDbg.MCP`
(untested drive-by, sharpdbg issue #8, no maintainer response).

**Every one of them wraps netcoredbg over stdio DAP.** So all of them inherit its
engine gaps: an agent inspecting a `List<Customer>` gets back the raw type name
because there is no `DebuggerDisplay`; `Dictionary<,>` comes back as bucket
internals; lambdas in eval fail. The wrapper layer is commoditized — five people
built it because it is a weekend of work. **The engine layer is not.** See §5.

---

## 2. Demand evidence

r/dotnet, "If you could change one thing about the .NET ecosystem?"
(`1vzoecp`, 2026-08-28, post 72 pts / 243 comments). Top 95 comments by score captured.

- **#1 comment in the thread, 180 pts** — 2.5× the post's own score, beating
  culture-dependent `ToString()` (104), AI-slop docs (91), UI framework sprawl (41):
  *"Give up the need for selling Visual Studio licenses… Opensource the debugger,
  migrate the performance tricks of visual studio to the cli, so everyone
  (agents, cli users) benefit from them."* — u/Plevi1337
- Separate top-level comment, 14 pts: *"Opensource the debugger — that would be epic."*
- u/_TIPS (6 pts) states the blocker correctly: vsdbg's license *"prohibits its use
  outside Microsoft's own products."*
- u/Kuinox makes the precise distinction: dbgshim is MIT, *"the communication layer
  between the debugger and the IDE isn't open source… finding pdbs, mapping to code
  lines"* — i.e. exactly §4C and §4D below.
- A Microsoft SDK team member replied **in that subthread** about MSBuild server mode
  and CLI performance, and **did not touch the debugger ask.** No signal of movement.
- sharpdbg's author posted his project in the thread and got **1 point.**

Read: demand is loud and unmet; awareness of existing options is near zero. That is a
distribution problem, which is a better problem to have than a demand problem.
**Note the top comment's exact wording — "(agents, cli users)".** The ask is not
only humans in Cursor.

---

## 3. netcoredbg baseline facts (verified from source; oracle reference)

| Thing | Value |
|---|---|
| Size | ~44k LOC C++ (`src/`), ~2.8k LOC C# (`src/managed`, netstandard2.0) |
| Pinned runtime | `CORECLR_BRANCH = release/10.0`, `DOTNET_CHANNEL = 10.0` |
| Protocols | DAP, GDB/MI, CLI (`src/protocols/`) |
| DAP commands implemented | **23** |
| Public CI | **None.** `.github/` holds only `pull_request_template.md` |
| Test suite | 95 dirs, overwhelmingly MI-driven (`MITest*`), 2 CLI tests, no DAP suite |

**Implemented DAP commands:** `initialize, launch, attach, configurationDone,
disconnect, terminate, threads, stackTrace, scopes, variables, evaluate,
setExpression, setVariable, continue, pause, next, stepIn, stepOut, setBreakpoints,
setFunctionBreakpoints, setExceptionBreakpoints, exceptionInfo` (+ `cancel`)

**Advertised capabilities:** `supportsConfigurationDoneRequest,
supportsFunctionBreakpoints, supportsConditionalBreakpoints, supportTerminateDebuggee,
supportsSetVariable, supportsSetExpression, supportsTerminateRequest,
supportsCancelRequest, supportsExceptionInfoRequest, supportsExceptionFilterOptions`
— plus `supportsExceptionOptions = false // TODO add implementation` (their comment).

**Subsystems worth studying closely before writing our equivalents** — this is where
the hard-won knowledge sits, and where a from-scratch implementation will get it
wrong first:

- Hot reload (`ICorDebugModule2::ApplyChanges`, `breakpoint_hotreload.cpp`)
- Async stepping (`stepper_async.cpp`, `metadata/async_info.cpp`)
- Just-My-Code (`metadata/jmc.cpp`, honors `DebuggerHidden` / `DebuggerStepThrough`)
- Interop / mixed native+managed on Linux (ptrace-based)
- Portable + embedded PDB reading (`SymbolReader.cs`, System.Reflection.Metadata)

---

## 4. The gap, by subsystem

Scoped against vsdbg, with current netcoredbg / sharpdbg state noted where known.

### A. Protocol surface (cheap, immediately visible)

| Gap | DAP surface | Notes |
|---|---|---|
| Logpoints | `logMessage` on `SourceBreakpoint` | **Format specifiers in a hole, 2026-10-24** (`{n, h}`, `{s, nq}`, as a watch takes them; `session::with_specifier`, test `logpoint_format.rs` -- before, `{n, h}` was evaluated as the expression `n, h` and refused). **Done 2026-09-25** (`engine::logpoint`; `{expr}` through the evaluator, a refusal rendered in place). Absent in netcoredbg. **Also the primitive trace-collect (§5) is built on.** |
| Hit-count breakpoints | `hitCondition` | **Per-hit cost measured 2026-10-25 (linux-x64, a 10,000-iteration loop; do not re-derive):** an unconditional breakpoint's first hit 30 ms from `configurationDone`; a hit count `== 10000` 1.8 s (0.18 ms a hit: the event and its `Continue`); a condition `i == 9999` or a logpoint ~10 s (~1 ms a hit), of which the condition itself is 61-82 us and the top frame ~600 us -- `ICorDebugThread::GetActiveFrame` alone is 597 us, the runtime unwinding to hand over any frame, which every ICorDebug debugger pays for a condition that reads a local. Under `never` the gates now take that frame alone (`frames::top`, not the whole walk and its `[Async]` heap reads); under `onRequest`/`always` they keep the walk, because a func-eval neuters frames and only walked threads are refreshed (a top-only frame read after a call found no `i`, measured). **Done 2026-09-25** (`engine::hitcount`; `N`, `== N`, `>= N`, `> N`, `< N`, `<= N`, `% N`; a condition-passing hit is what counts; on function breakpoints too). Absent in netcoredbg. Matters far more for agents than humans — they cannot watch. |
| Exception options | `supportsExceptionOptions` | **Per-type break-on-throw is done, as a filter condition** (`ExceptionFilter`'s `condition`, `session.rs`): both filters take `supportsCondition`, full type names separated by spaces or commas, a leading `!` for every type but those -- VS Code's "Edit Condition" on an exception filter, where its UI puts per-type control. `supportsExceptionOptions` itself (Visual Studio's exception-settings tree, `exceptionOptions` paths) is not offered: VS Code sends it only to an adapter that asks, and shows no tree for it. Recorded 2026-10-25. |
| Source request | `source` | **Embedded half done 2026-10-24**: a document whose text the PDB embeds (`EmbeddedSource`, inflated in `ppdb`) and whose path is no file here carries a `sourceReference` on its frames, breakpoints and loaded-source entries, and `source` serves it; VS Code opens it as a `debug:` document by itself. **SourceLink half done 2026-10-24** (§4D): a document neither on disk nor embedded whose PDB's SourceLink map names a URL `sourceLinkOptions` allows gets the same reference, and `source` fetches it. Decompiled source (§4D) not started |
| Module list | `modules`, `loadedSources` | **Done 2026-10-24**: `modules` lists the loaded modules (id, name, path, symbol status and PDB path, `isOptimized` from the runtime's JIT flags at load, `isUserCode`, address range), paged; `loadedSources` one entry per document of their PDBs, also announced as `loadedSource` events. Neither oracle answers either request (measured), so no harness knob; engine tests and vscode-smoke |
| Breakpoint resolution | `breakpointLocations` | **Done 2026-09-25**: answers the span each line would bind to, from the PDB before the module loads. Stops silently-misplaced breakpoints |
| Inline breakpoints | `SourceBreakpoint.column` | **Done 2026-10-24** (`PortablePdb::resolve_column`, `LineBreakpoint::column`): VS Code's Shift+F9. A column binds the statement starting there in whatever method holds it -- a lambda's body, a `for` header's condition or increment -- else the innermost statement covering it, else the line's rule; the answer carries the column bound. `breakpointLocations` now offers every statement starting on a line, which is what VS Code draws its inline positions from (a `for` header answers three; `gates.rs` updated). Engine test `inline.rs` (the line binds `Repeat`, the lambda body's column stops in the lambda with `n` in scope), vscode-smoke session 11 (VS Code sets it at the column). Neither oracle's `breakpointLocations` is captured, so no row moves. |
| Autocomplete | `completions` | **Done 2026-10-24** (`engine::completions`): locals, `this`'s members and the frame class's statics; after `expr.` the receiver's instance members over its hierarchy (a struct copy's fields); after `Type.` its statics -- read without running anything in the program in any mode. VS Code's Debug Console drives it (vscode-smoke). |
| Step-in targets | `stepInTargets` | **Done 2026-10-24** (`session::call_targets`/`target_follow_up`): the calls left in the statement, in the order they run (just-my-code: the frame's own module; step filtering: no accessors or operators); `stepIn` with a `targetId` stops only in that call -- out of the others, on into the statement, at the next statement if it is never made; the n-th of several same-named calls by count. Neither oracle supports it. |
| Stepping granularity | `statement` / `line` / `instruction` | **`instruction` done 2026-10-24** (`supportsSteppingGranularity`; `session::step_instruction`): `next`/`stepIn`/`stepOut` with `granularity: "instruction"` run one machine instruction -- a stepper over the native range of the instruction at the IP (`SetRangeIL(FALSE)`, the length from the decoder, §4E), a step out for `stepOut` -- and stop wherever that lands, with no follow-up. **Not a just-my-code stepper**: the runtime refuses any unmapped-stop mask on one (`CordbStepper::SetUnmappedStopMask`, E_INVALIDARG), so a JMC stepper cannot stop in a prolog, an epilog or unmapped code, which are instructions too. Measured (linux-x64, corpus `Disasm`): over steps one row at a time, a call included (the callee runs, the stop is the instruction after it); into a call stops at the callee's first instruction, `push rbp`, in the prolog, before any line, the caller's IP the return address; out stops at the return address, mid-line, before the result is stored. So at this granularity just-my-code and step filtering do not apply -- a step into a framework call lands in the framework, as in a native debugger; a choice made here, not the user's, and open to change. `statement`/`line` stay the source step. VS Code sends `instruction` by itself when the disassembly view has focus (vscode-smoke session 11). Neither oracle supports it. |
| Restart | `restart`, `restartFrame` | **`restartFrame` done 2026-10-24, for the top frame** (`Controller::restart_frame`, `supportsRestartFrame`, `canRestart` on the top frame only): the frame moved to its method's first visible statement by `goto`'s `SetIP`, the stop re-established with reason `restart`. Its locals keep their values (nothing re-runs their initialisers) and its arguments are as the method left them. A deeper frame is refused, saying why: the runtime moves the leaf frame only (`CordbJITILFrame::SetIP`) and ICorDebug cannot drop frames without running them, so restarting one would mean stepping out first, running the code above it -- not done silently. Engine test `restart.rs`, vscode-smoke session 11. **`restart` (the session) done the same day** (`Controller::restart`, `supportsRestartRequest`): the old process ends without its `exited`/`terminated` reaching the client, what the client set (breakpoints, function breakpoints, exception filters) is kept and binds again as modules load with hit counts from zero, `configurationDone` stands, and the program launches again with the configuration the request carries (the session's own when it carries none); an attach session re-attaches to its process. Bindings, instruction breakpoints, a trace and goto targets of the old process are dropped. A program in a terminal is still restarted by the client (stop, start). Before this VS Code emulated restart with a new adapter, the path that once never sent `configurationDone` under load. Engine test `restart.rs`; vscode-smoke session 3 now sees VS Code send `restart` and the session go on. |
| Hover eval | `supportsEvaluateForHovers` | **Offered** (`EvalContext::Hover`): a hover is an implicit read, so under `funcEval: onRequest` it offers a call instead of making one (EVALUATOR.md §8 question 3). vscode-smoke drives hovers. Recorded 2026-10-25. |
| Value formatting | `supportsValueFormattingOptions` | **Done 2026-10-24** (`engine::format`): DAP `format.hex` on `evaluate`/`variables` (integral values at the type's width, two's complement, a char as `0x0041 'A'`), and Visual Studio's watch specifiers `, h` / `, d` / `, nq`; applied to the answer, never inside an evaluation. Neither oracle supports it. |
| Paged stacks | `supportsDelayedStackTraceLoading` | **Offered**: `stackTrace` honours `startFrame`/`levels` and answers `totalFrames`. The walk itself is not lazy -- measured 2026-10-24 on linux-x64, an 802-frame stack in 8 ms, so the page saves the client's rendering, not the engine's time. Recorded 2026-10-25. |
| Cancel | `cancel` (`supportsCancelRequest`) | **Done 2026-10-24**: a reader thread answers `cancel` while the request queue is busy. A read-only request (`evaluate`, `variables`, `stackTrace`, `completions`, ...) still queued is answered `cancelled` without running; one running is cancelled through the engine (`Engine::cancel`, by the request's seq), whose func-eval pump polls for it and aborts the evaluation the way `funcEvalTimeoutMs` does, so a watch stuck in a slow getter comes back in seconds rather than at the timeout. Resume, step, write and launch requests are answered for what they did. Engine test and a DAP check; not driven by vscode-smoke (VS Code sends it only when it abandons a request). The reader thread found a race the single-threaded loop hid: a launch swaps the standard handles for the debuggee's pipes while it creates the process, and a read through fd 0 in that window read the child's stdin and took its end of file as the client's, ending the session (vscode-smoke `embedded`, three requests arriving together); the protocol now reads and writes through duplicates of stdin and stdout made at start, which the debuggee does not inherit. |
| User-unhandled out of `async void` | `user-unhandled` filter | **Done 2026-10-25** (`session::is_async_void_builder_catch`): an exception escaping an `async void` method was never user-unhandled -- Roslyn wraps the `MoveNext` body in a catch that hands it to the builder, which rethrows it on the thread pool, and that catch is in user code -- so the first stop was the process dying, on a pool thread in CoreLib. The PDB records that catch's IL offset for async void only (`ppdb::AsyncInfo::catch_handler`); a handler found at it (`CATCH_HANDLER_FOUND`'s `nOffset`) is not the user's, so the stop is at the throw, in the method, `userUnhandled`. A catch the method writes is at another offset and stays the user's; an `async Task`'s exception rides its task, untouched. Test `engine/tests/async_void.rs` (fails without it: "An unhandled exception ... in System.Private.CoreLib.dll"); corpus `AsyncVoid`; scenario `asyncvoid` (netcoredbg and sharpdbg both miss the stop, `gap`). |
| Exception stack trace | `exceptionInfo` `details.stackTrace` | **Done 2026-10-24** (`render::exception_stack_trace`): the exception's `StackTrace` property, as the program answers it, shown by VS Code's exception widget. The getter builds it with `System.Diagnostics.StackTrace`, whose frames come from the runtime, so it is a call: under `always` only (an implicit read); absent under `onRequest` and `never`, never rebuilt from the stop's frames, which are not the exception's once it has been rethrown. difftest's capture cuts `details` to fields that exclude it, so no row moves. Engine test in `funceval_rendering.rs`. |
| Exit code (Linux) | `exited` `exitCode` | **Done 2026-10-24** (`engine/src/exitcode.rs`): was always 0 on Unix. dbgshim forks the debuggee and the PAL reaps it with `waitpid`, so, as netcoredbg does (`waitpid.cpp`, MIT), the adapter defines `waitpid` itself: the dynamic linker binds the PAL's calls to the executable's definition, which forwards to libc's and keeps the tracked pid's status (a signal: 128 + its number, where netcoredbg answers 1). Engine test (`terminal.rs`: 14 for the corpus's `"(end of input)".Length`; 0 with tracking off) and a DAP check. Not on macOS (two-level namespace; it needs `DYLD_INTERPOSE`), not for an attach or a terminal launch (not this process's child). **Fixed the same night:** the status was kept for one pid, so two sessions in one process (an engine test file's parallel tests) could answer one with the other's code -- `step_returns.rs` read 137, a terminated neighbour's SIGKILL, for a program that returned 0; now a code per pid (`exitcode::exit_code(pid)`). |
| Environment file | launch `envFile` | **Done 2026-10-24** (`crates/hexdbg/src/envfile.rs`): the C# extension's setting, read by the adapter so any client has it -- dotenv lines (`#` comments, `export `, double quotes with `\n` `\"` `\\` escapes, single quotes literal), relative to `cwd`; `env` wins where both name a variable, and a later line over an earlier one. A missing file or a line that sets nothing refuses the launch, naming the line. Unit tests and a DAP check (the program reads both variables through `Environment.GetEnvironmentVariable`). |
| Console messages | launch `logging.exceptions` / `logging.moduleLoad` | **Done 2026-10-24** (`DebugEvent::ExceptionThrown`; `dap.rs`): vsdbg's settings. Every first-chance exception, stopped for or not, is a console line in vsdbg's words, `Exception thrown: 'System.InvalidOperationException' in Smoke.dll` (on by default, as in vsdbg); every module load `Loaded '<path>'. Symbols loaded.` / `Symbols not found.` (**off** by default here, unlike vsdbg: the modules view carries the same, and a line per framework assembly buries the program's output). difftest records the console only in logpoint scenarios (`gates`, whose program throws nothing: green). Engine test `console.rs`, a DAP check. |
| Run in terminal | `console: integratedTerminal` / `externalTerminal`, `runInTerminal` | **Done 2026-10-24 (Unix)** (`crates/hexdbg/src/terminal.rs`, `Request::LaunchHeld`): the client runs this binary as a launcher (`--launch-held ADDR TOKEN -- dotnet app.dll ...`) in its terminal; the launcher calls back on a loopback socket with a token and its pid and waits; the engine registers for that pid's runtime startup and releases it, and the launcher `exec`s the program, keeping the pid and start time dbgshim's startup handshake is keyed by -- the same catch as a process the engine creates suspended. So a program that reads its console can be debugged (under `internalConsole` its stdin is a pipe nobody writes). A client without `supportsRunInTerminalRequest`, and Windows (no `exec`), fall back to the internal console and say so in the console. Engine test (`tests/terminal.rs`, a shell as the holder, the program reading the next line of the same stdin), a DAP check, and vscode-smoke session 9 (VS Code's integrated terminal; the test types into it and the breakpoint after the read shows it). Neither oracle supports it. Not done: Windows (a launcher that creates the program suspended), and the exit code, which is not read on Unix for any launch (`session::exit_code`). |
| Value locations | `valueLocationReference`, `locations` | **Done 2026-10-25** (`engine/src/locations.rs`): a delegate's variable links to its target method's source -- `ICorDebugDelegateObjectValue::GetFunction`, then the method's first visible sequence point -- so VS Code renders `twice` (`Func<int, int>` holding `v => v * 2`) as a link that opens the lambda's body, not the statement that declared it. Nothing runs in the program. No link for a multicast delegate with several targets, a target without symbols, or a value from an earlier stop (the reference carries the stop's generation). Neither oracle sends one; difftest captures name, value and type, so no row moves. Test `engine/tests/locations.rs` (fails with the lookup off) and vscode-smoke session 16. |
| Run without debugging | launch `noDebug` | **Done 2026-10-25** (`crates/hexdbg/src/nodebug.rs`): was not read, so VS Code's Ctrl+F5 debugged the program and stopped at its breakpoints. Now the program runs as a plain child of the adapter -- no runtime registration, nothing of the debugger in it -- starting at `configurationDone`, its stdout/stderr relayed as they come, its exit code reported (128 + signal on Unix), `restart` re-running it and `terminate` killing it (the kill is unit-tested in `nodebug.rs`; the restart path is not tested -- every corpus program ends before a restart could be sent); under `console: integratedTerminal` the client runs it directly and the session lasts while the pid it reports lives (Linux and macOS; on Windows it ends at once). vsdbg's behaviour. Tests `crates/hexdbg/tests/nodebug.rs` (a control launch without the flag stops at the same breakpoint) and vscode-smoke session 15. Found while checking a claim in CONFIGURATION.md that turned out false: settings the adapter does not read were silently dropped; they are now named on the console (`settings.rs`). |
| Clipboard context | `supportsClipboardContext` | **Not needed, measured 2026-10-25**: no value is truncated for display here (a string, a `ToString`, a `DebuggerDisplay` are shown whole), so VS Code's "Copy Value" of `variable.value` already copies all of it. Offering the capability would add nothing but a `clipboard` evaluate that is an implicit read under `onRequest`. Revisit if display truncation is ever added. |

### B. Expression evaluator

netcoredbg uses Roslyn **only as a parser** (`CSharpSyntaxTree.ParseText` →
hand-written walker → C++ stack machine, `src/managed/StackMachine.cs` →
`src/debugger/evalstackmachine.cpp`). **No `SemanticModel`, no binder, no overload
resolution, no type inference.** ~78 `SyntaxKind`s handled; verified *not* handled:
lambdas, LINQ (query and method-chain), string interpolation, tuples,
ranges / indices, pattern matching, `switch` expressions, anonymous types, `with`,
array creation, collection expressions, `await`, `default(T)`, `nameof`,
null-forgiving `!`, `stackalloc`, `throw` expressions.

**Measured live, 2026-08-30 (`difftest/`):** the gap reaches simpler expressions than the
source reading suggested. `numbers.Length` on an `int[]` local fails outright — *"The name
'numbers.Length' does not exist in the current context"* — while `numbers[2]` returns `4`
and `names.Count` returns `2`. So indexing works and a property on a class works, but a
property on an array local does not resolve. `difftest/scenarios/basics.json` is the
standing regression case.

Three paths, not two:

- **B1 — incremental stack machine.** Cheap per feature. Lambdas and LINQ are
  effectively unreachable this way; they need a binder and IL emission.
- **B2 — compile and func-eval.** Real `CSharpCompilation` over the frame's scope,
  bind, emit IL into a synthetic method, `ICorDebugEval2::CallParameterizedFunction`.
  What Visual Studio does. Roslyn's expression compiler is MIT and in-repo; the
  portable Dkm-free core is `src/ExpressionEvaluator/Core/Source/ExpressionCompiler`
  (the outer shell binds to VS's closed Concord reference assemblies — avoid it).
- **B3 — compile and *interpret IL* (recommended default).** Same Roslyn front half
  as B2, but execute the emitted IL in an in-process interpreter, falling back to
  func-eval only when the expression genuinely calls user code. **Func-eval is the
  single largest source of both latency and deadlock in a debugger** — every call
  must resume debuggee threads. sharpdbg appears to have taken this path
  (`IlInterpreter`, their issue #30) and claims working lambdas-in-eval.

**Spike B3 before committing.** Verification target: set a breakpoint, evaluate
`list.Where(x => x.Id > 5).Select(x => x.Name).ToList()` in a watch expression.

**Decided 2026-09-10: B3's shape, in Rust, without the Roslyn front half and without
emitting IL** (`hexdbg/EVALUATOR.md`). The user's expression is walked as our own AST; a
Rust CIL interpreter runs only the methods that already exist in the debuggee (getters,
`ToString()`, proxy constructors, `Where`) over a `Memory` trait the engine implements on
ICorDebug; `ICorDebugEval` is the fallback for the calls it cannot make. Roslyn is used
offline as **two** oracles: `tools/roslyn-oracle` for what an expression *parses to*, and
`--constants` for what it *means* — the type C# gives it, the value C# folds it to, and the
diagnostic C# reports. Neither runs inside the debugger, and both have their output
committed so the tests need no .NET SDK. The lambda gate above stays, and is the case where
the interpreter calls back into the AST evaluator for the delegate. Two new workspace
crates, `csharp-expr` and `cil`, meant to be published on their own once the trait stops
moving.

### C. Value presentation

- **`DebuggerDisplay`** — the difference between a watch window showing `Count = 3`
  and showing a raw generic type name. Highest visible-quality-per-line item in the
  plan. Doubly so for agents, which cannot "just expand the node" to recover from a
  useless summary.
- **`DebuggerTypeProxy`** — required for sane `Dictionary<,>`, `Lazy<T>`, `Task<T>`,
  `ImmutableArray<T>`.
- **`DebuggerBrowsable`** — full `Never` / `Collapsed` / `RootHidden`.
- **Measured baseline, 2026-08-30 (`difftest/`, scenario `shapes`): netcoredbg honours
  none of the three.** `[DebuggerDisplay("{Amount} {Currency,nq}")]` renders as
  `{Shapes.Money}` rather than `12.5 USD`; `[DebuggerBrowsable(Never)]` does not hide the
  field; `[DebuggerTypeProxy]` is ignored and the object expands to its real members. This
  item is therefore greenfield differentiation against the MIT baseline, not catch-up —
  which is what makes it the best visible-quality return in the plan.
- **`DebuggerDisplay` done 2026-09-05**, scored against the `display` scenario's seventeen
  shapes. sharpdbg, the only arm that honours it, turned out to get five of them wrong —
  no quoting so `,nq` is a no-op, no `\{` escape, a failing fragment replacing the whole
  value, a null on a fragment path throwing out of the display, `Name`/`Type` folded into
  the value — and to ignore the attribute's inheritance.
- **`DebuggerBrowsable` done 2026-09-05** (`Never`, `Collapsed`, `RootHidden`, on fields,
  statics and base-class fields), scored against the `members` scenario. **The baseline
  above needs one correction: netcoredbg honours the attribute on a *property* and not on
  a field**, so "honours none of the three" is true of `Bag.Hidden` and not of a `Never`
  property. Two more sharpdbg defects: `RootHidden` lifts an array but not an object, and
  a proxy whose constructor throws expands into the thrown exception's members. The trap
  worth knowing: the compiler puts `[DebuggerBrowsable(Never)]` on every auto-property
  backing field and on a primary constructor's capture.
- **`DebuggerTypeProxy` is Phase 3, not Phase 2.** A proxy's members are computed by user
  code, so honouring the attribute means constructing the proxy in the debuggee and
  reading it — a func-eval. Measured and recorded as a gap on hexdbg; sharpdbg does it
  through its IL interpreter.
- **Collection & dictionary views done 2026-09-06**, with the `Raw View` node under them,
  scored against the `views` scenario. A hardcoded reading of the array-backed BCL layouts
  (`engine/src/collections.rs`), deliberately, because the general mechanism is
  `[DebuggerTypeProxy]` and that is Phase 3; unknown and tree-backed types fall back to the
  raw expansion. Paged the DAP way — `indexedVariables` plus a `start`/`count` window — not
  bucketed into `[0..99]` as sharpdbg does. Two layout facts had to be measured: the two
  entry types spell their fields differently, and a freed entry's `next` is **-2, not -3**.
  A ninth sharpdbg defect (a dictionary view `ToString()`s its values) and one hexdbg bug
  (an accessor lookup stopping at a generic base class) came out of it.
- **Walked collection views — Done 2026-10-24** (`engine/src/walked.rs`, the walks and the
  layout table in `collections.rs`): the node-backed BCL collections the first table left
  raw, read the same way -- field by field, **no func-eval and no interpreter**, so `never`,
  `onRequest` and `always` show the same view and the `[DebuggerTypeProxy]` (offered or
  made since step 4) stays behind it. `LinkedList<T>` (the circular `next` chain from
  `head`), `SortedSet<T>` and `SortedDictionary<K,V>` (an in-order walk of the red-black
  tree, the dictionary's `TreeSet` of `KeyValuePair`s named by key), `ImmutableList<T>`
  (element `i` by descent over subtree counts), `ImmutableDictionary<K,V>` (the hash trie in
  order, a bucket's first pair before its collisions), `ConcurrentDictionary<K,V>` (bucket
  chains under `_tables`, counted from `_countPerLock`), `ConcurrentQueue<T>` (segments from
  each head, `GetCount`'s own arithmetic; a slot whose enqueue has not finished is said in
  place), `ConcurrentStack<T>` (no count field: counted by the walk), and the two windows,
  `ArraySegment<T>` and `ImmutableArray<T>` (summary `Length = N`, its own display's text; a
  default one has no view). `ObservableCollection<T>` was already viewed through
  `Collection<T>`. Each order is the type's `GetEnumerator`, read at v10.0.13 in
  `dotnet/runtime` (the non-CoreLib files fetched at the tag), and the node field names
  measured live -- `SortedSet<T>.Node`'s are auto-property backing fields. **Bounds:** the
  count field, a hard cap of a million nodes per walk and 128 levels per tree; a walk that
  ends early says so in each missing element's place. **Refusals:** a missing field (the
  collection's, or the first node's) is no view; `GetViewBetween`'s `TreeSubSet` derives from
  `SortedSet<T>` but walks the whole set's tree under a stale cached count (measured: it read
  `Count = 0` with the refusal off), so it is refused on the way up the hierarchy;
  **`PriorityQueue<TElement,TPriority>` is decided against**: its array is a heap, whose
  order after `[0]` is not the dequeue order, and its proxy sorts by running the queue's
  comparer -- program code -- so array order under `[0]`, `[1]`, … would be a plausible
  wrong sequence; it stays raw (the proxy is offered/made as before). A walked child's path
  is a new `Source::Walk` (a field followed `n` times), so a list's element 900 is one path
  node and `setVariable` re-resolves it by a loop. The summary is the `[DebuggerDisplay]`
  reproduced only where the attribute is the one the view knows (`Count = {Count}`), so a
  subclass's own display is rendered as before; `immArray.Count` (an explicit interface
  member) is not answered from the view. **Tests:** `engine/tests/walked_views.rs` on corpus
  `NodeViews` (every view element by element, paging, writes through seven layouts, the
  refusals, `never`), unit tests on each walk with a fake heap (early ends, cycles, the cap)
  and on the layout table's refusal, each failing with its part switched off. **Measured:**
  `cargo test` 470, the new `nodeviews` scenario (five arms) and `views` triaged
  (`difftest/README.md` "Walked collection views"); every walked view's elements agree with
  sharpdbg's proxy-made ones, in order. (The "not done" list this entry ended with is the
  next entry.)
- **Walked views, second batch, and indexing through them — Done 2026-10-25**
  (`collections.rs`, `walked.rs`, `values::view_element` / `view_lookup`). **Positional
  indexing** answered out of the view, as `List<T>`'s already was: `ArraySegment<T>`,
  `ImmutableList<T>`, `ImmutableSortedSet<T>` (element `i` by descent, what their `ItemRef`
  does) and `ImmutableArray<T>` (`collections::indexes_by_position`). Past either end the
  indexer's own exception and message, read off each indexer at v10.0.13
  (`collections::out_of_range`: `ArgumentOutOfRangeException` with ThrowHelper's
  `IndexMustBeLess` for a segment and `Requires.Range`'s default message for the AVL lists,
  `IndexOutOfRangeException` for `ImmutableArray`), and a default `ImmutableArray`'s
  `NullReferenceException` whatever the index -- in every mode, where `never` used to refuse
  (the interpreter needed `System.SR`'s initializer for the message) and `onRequest` offered
  to run it. **Key lookups** for `ConcurrentDictionary<K,V>` and `SortedDictionary<K,V>`,
  by finding the child the view names by that key, under the rule the 2026-09-10 record set
  for `dict["c"]` ("a comparer check written on purpose", `collections::lookup_rule`): the
  value's own type (no subclass, which could declare its own indexer); an integral, `char`,
  `bool` or `string` `TKey`, whose rendering is injective (`collections::KeyType` says why
  not `double`, `decimal`, enums or `object`); the argument converted to `TKey` as C#
  converts it (`convert_key`: `sortedInt[20]` reaches a `long` key; `concurrentInt[2L]` is
  CS1503 and the view declines it -- the interpreter's indexer call then answers `"two"`,
  a pre-existing overload-resolution leniency in the binder, not this); and a comparer whose equality is the rendering's -- measured live:
  `ConcurrentDictionary`'s null comparer for a value key and its non-randomized (or
  randomized) ordinal wrapper for a string one, `SortedDictionary`'s `GenericComparer<TKey>`
  for value keys and `OrdinalCaseSensitiveComparer` (`StringComparer.Ordinal`) for strings.
  `SortedDictionary<string,V>`'s *default* comparer is the culture's: a key found by its text
  is the program's answer (keys comparing equal cannot both be in the tree), a key not found
  is not proved absent, so it goes to the indexer as before (`LookupRule::FoundOnly`).
  `OrdinalIgnoreCase` and any comparer the program supplied are never answered. A key not
  there is `KeyNotFoundException` with `SR.Arg_KeyNotFoundWithKey`'s text; a walk that ends
  early is said, never taken for "not there". `Dictionary<K,V>` itself (`dict["c"]`) and
  `ImmutableDictionary` are not given the lookup -- still the interpreter's. **New views:**
  `ImmutableSortedSet<T>` (`Counted`, the same node fields as `ImmutableList<T>`),
  `ImmutableHashSet<T>` (the `Trie` of single values, `pairs: false`), `ConcurrentBag<T>`
  (`Layout::Bag`: the work-stealing queues along `_nextQueue`, each read *tail first* because
  `DangerousCopyTo` copies backwards -- `ToArray` is `GetEnumerator`; the count is each
  queue's adds-and-takes less its steals; a queue whose `_currentOp` is not `None` or whose
  counters disagree with head and tail -- a thread stopped inside a push, pop or steal -- is
  said in place of its elements, `collections::bag_slots`), and the `.Keys`/`.Values`
  objects of `Dictionary` and `SortedDictionary` (`Layout::Projected`, the dictionary's own
  view with one half of each pair, named `[i]`). `.Count` on each is the view's count. Every
  order measured against the program's own enumeration (corpus `NodeViews` prints its
  `string.Join`s before the stop) and sharpdbg's proxy: `1,3,5,7`; `9,6,2`; `x,xx,y`;
  `20,10,2,1`; `c,a,d` across a removed entry. A key, and an element of an immutable set, are
  refused by `setVariable` (each is filed by its own value; the program cannot write one
  either); `SortedSet<T>`/`HashSet<T>` elements are the same shape and are still writable, as
  before -- **the user's call**. A throw the view raises goes through `walked::threw`, today
  the refusal shape (`"System.X: message"`), the one line that becomes `Error::thrown` when
  the typed throw reaches the surface. **Tests:** `engine/tests/walked_views.rs` (four new,
  each failing with its part off: positional and throws under `never` and `onRequest`, key
  lookups and the two declined comparers under `never`, the batch's order, the writes and
  refusals) and unit tests on `bag_slots`, `convert_key`, `lookup_rule`, `out_of_range`.
  `cargo test` 501 green, vscode-smoke 232/232, `nodeviews` (five arms), `views`,
  `collections`, `comparer`, `nc-evalarraysindexers` green live (`difftest/README.md`
  "Walked views, second batch"). **Not done:** `SortedList`'s `KeyList`/`ValueList`, the
  `Dictionary`/`ImmutableDictionary` key lookup by the same rule; a `long` index on a
  positional view is read as a position (`binder::positions` flattens every integral to
  `i64`), which C# rejects for `List<T>`, `ArraySegment<T>` and the immutable lists --
  pre-existing for `List<T>`, now reaching the new positional views too.
- Static members node **done**; non-public members node
- Hex / decimal formatting
- **Return value on step-out** — **Done 2026-10-04** (`session::return_value_after_step_out`):
  a step that completes by returning reads the callee's return value through
  `ICorDebugILFrame3::GetReturnValueForILOffset` and lists it as `$returnValue`, first in
  `Locals` on the frame the step landed on, and resolvable in `evaluate` like a local
  (`$returnValue * 2`, `$returnValue.ToString()`). No stepper machinery was needed: a
  `STEP_RETURN` already stops at the call's return address, the one native offset the
  runtime reads the register at; the call is found by asking the runtime about each
  `call`/`callvirt` in the caller's IL, nearest the IP first. `void` and struct returns
  are the runtime's own refusal and show nothing. Neither oracle has it.
- **Return values on a step over** — **Done 2026-10-24** (`engine/src/returns.rs`), Visual
  Studio's Autos behaviour: after a step over a statement, `Locals` lists what each of its
  calls returned, `$returnValue` first (the last call's, so the pseudo-variable keeps its
  meaning) and then one row per call in the order they returned, e.g. `Program.Square
  returned` = 25, `Program.Twice returned` = 8. The step-out path could not do this: the
  runtime reads a value only at its call's return address, and a step over returns from
  its calls inside the step. So before the step, every `call`/`callvirt` in the stepped
  statement's IL range is asked for its live offset (`ICorDebugCode3::GetReturnValueLiveOffset`,
  on the stepping frame's own native code: the runtime finds the native call from the JIT's
  call-site map and decodes it, so no decoder of ours is involved; `void` and the structs it
  will not read are its refusal there, so they get no breakpoint and no row), and a native
  breakpoint goes at each offset (`ICorDebugCode::CreateBreakpoint`, as an instruction
  breakpoint). A hit on the stepping frame -- same thread, same method, same stack range;
  the depth where the runtime has no range -- reads `GetReturnValueForILOffset`, keeps the
  value past the `Continue` (a strong handle on an object, the bytes of a primitive, made
  again at the stop with `ICorDebugEval::CreateValue`, which runs nothing), removes that
  call's breakpoints and continues without a stop; the stepper stays active and the step
  goes on. A hit anywhere else (a recursive call through the same return address, another
  thread, a lambda's own frame) is continued and ignored. Every breakpoint goes with the
  stop that ends the step, whatever it is; the rows are listed only at a step stop on the
  frame the step started on, so a breakpoint or an exception inside a callee, a pause, or a
  step that leaves the method (today's step-out `$returnValue`) shows none. Matched by COM
  identity before anything else, because the offset is native and an async step's or a
  line's IL breakpoint in the same method may carry the same number. **The name** is VS's:
  its documented Autos screenshot (learn.microsoft.com, "View return values in the Autos
  window") shows `Program.<Main>$.__sumVars|0_0 returned` -- the declaring type and the
  metadata name of the method, then "returned"; whether VS adds the namespace cannot be read
  from it (a top-level program has none), so the type is the short name `stepInTargets`
  labels already use, and the method name is the metadata's (`get_Name`, a local function's
  `<Main>g__Local|0_0`), as VS shows it. Two calls of one method are two rows, the second
  numbered (`Program.Square returned (2)`), because a row is found again by its name when a
  client expands it. Read-only like the `$` names; not offered as completions. **Tests:**
  `engine/tests/step_returns.rs` on corpus `Returns` (two calls 25 and 8, a void call,
  a string, a recursive call where the deeper frame's 1 must not be taken for the stepping
  frame's 2, a step interrupted by a callee's breakpoint and by an exception, and the next
  step listing only its own call), each failing with its part switched off (no watch; no
  frame check; rows taken at any stop); vscode-smoke's `linq` session checks the rows after
  its `next` (`Person.get_Name returned` = `"Bo"`, `List.get_Count returned` = 3,
  `DefaultInterpolatedStringHandler.ToStringAndClear returned` = the line's string, which is
  `$returnValue`). **Measured:** `cargo test` 439, vscode-smoke 209/209; `stepping` and the
  five ported stepping/break scenarios live and green with no row moved (difftest/README.md
  "Return values on a step over": a landing records no `Locals`, and no evaluated landing
  follows a step over a call). **Not done:** a step that throws into a handler of the same method lands in
  the handler's funclet, which the runtime reports as another frame, so it lists nothing
  (asserted as such); across an `await` that suspends, the calls after the resumption run
  in another `MoveNext` invocation and are not listed; a step *in* that passes over
  non-user calls and lands on the next line lists nothing (only `next` watches); a
  `newobj` has no return value to read; a null reference's row is typed `object`.
- `$exception` pseudo-variable — **done 2026-09-05** in `Locals`; **in `evaluate` since
  2026-10-04**, through the same `FrameInfo::pseudo` list as `$returnValue`.

### D. Symbols

- **SourceLink** — without it there is no stepping into BCL or NuGet source. Table stakes.
  **Done 2026-10-24, off by default** (`ppdb::SourceLink`, `engine/src/symbols.rs`,
  `Modules::source_text`; DESIGN.md §6). The map is the module row's `SourceLink` custom
  debug information, read with the spec's rules as Roslyn's `SourceLinkMap` applies them
  (a key's `*` only last, the value's once; case-insensitive; longest key wins; the matched
  rest escaped per segment, `\` folded). A document whose path is no file here, whose text
  is not embedded, and whose URL a `sourceLinkOptions` rule allows (vsdbg's attribute and
  shape: `{"<url prefix>*": {"enabled": true}}`, longest pattern wins) carries the same
  `sourceReference` an embedded one does; the network is touched only by the `source`
  request, never at module load. The text is fetched with `ureq` (rustls with the
  platform's verifier, `HTTPS_PROXY`/`NO_PROXY`, loopback never proxied), cached under
  `<cachePath or per-user cache>/sources/<scheme>/<host>/<path>`, keyed by URL and never
  revalidated, and **checked against the document's checksum in the PDB** (SHA-1/SHA-256):
  another revision of the file is refused, since its lines would not be the sequence
  points' lines, except that a copy whose line endings differ is hashed the other way
  round and served as compiled (a Windows CI build compiles a CRLF checkout of a host that
  serves LF). A failed fetch is the `source` request's refusal with what the host said.
  **Off unless configured** because fetching URLs a package author chose, unseen, is the
  user's decision; vsdbg and Visual Studio fetch by default, **neither oracle has
  SourceLink** (netcoredbg 3.2.0-1092 never sets a `sourceReference`; sharpdbg 293d77f
  always sends `sourceReference: 0` and decompiles a module with no PDB instead), so the
  evidence is the engine's `tests/sourcelink.rs` (corpus `SourceLinked`, a loopback server
  on port 28461 the PDB names, no internet), `ppdb`/`symbols` unit tests and vscode-smoke's
  eighth session. **Verified live** through this box's TLS-re-terminating proxy: the
  `Ardalis.GuardClauses` 5.0.0 package (PDB beside the dll, built on Windows CI, SourceLink
  to raw.githubusercontent.com) stopped in `GuardAgainstNullExtensions.cs` and fetched it in
  ~0.2 s; GitHub served LF, the checksum matched the CRLF spelling. Not done: authenticated
  hosts (a private repository's SourceLink), an embedded PDB in the dll (still unread),
  DAP's `Source.checksums`.
- **Symbol servers** — symstore / MSDL client; port from `dotnet/symstore`
  **Done 2026-10-24, off by default** (`symbols::find_symbols`, `Module::attach_found_symbols`;
  DESIGN.md §6). For a module with no PDB beside it, with **just-my-code off** (with it on a
  module that is not the user's is never stopped in, so nothing is fetched), the portable PDB
  the CodeView entry names (minor version `0x504D`; a Windows PDB is not looked for) is
  looked up by its SSQP key `<name>/<guid N>FFFFFFFF/<name>` (`dotnet/symstore`'s
  `PortablePDBFileKeyGenerator`) in the C# extension's settings, read from its schema
  (`src/tools/VSSymbolSettings.json`): `symbolOptions.searchPaths` (server URLs, or
  directories holding the PDB by name or in that layout), then
  `searchMicrosoftSymbolServer` and `searchNuGetOrgSymbolServer` (both default false there
  too); `cachePath` as for SourceLink, under `symbols/<key>`. A PDB whose id is not the
  CodeView GUID is refused and said, like one beside the dll; a 404 is the ordinary miss;
  other failures and each load are written to the console (`Log`). The symbols give frames
  lines, breakpoints places to bind and SourceLink documents, and leave the module **not
  user code**. **Stepping into** such a module needs vsdbg's `suppressJITOptimizations`
  (added, default false): the stepper is always a JMC stepper (DESIGN.md §7), and the
  runtime refuses JMC status on a module that may be optimized (`CORDBG_E_CANT_SET_TO_JMC`,
  0x80131323, measured on CoreLib 10.0.13), so with it the module is compiled for debugging
  and set JMC; without it a step goes through it. `moduleFilter` is refused at launch (not
  built). **Verified live** (this box, through its proxy, linux-x64, runtime 10.0.13): with
  `justMyCode: false` and `searchMicrosoftSymbolServer`, CoreLib's PDB (2.3 MB) and those of
  System.Runtime, System.Collections, System.Console came from msdl on first launch (~1.2 s
  a module), from the cache after; a breakpoint in a `List.ForEach` lambda showed
  `List<int>.ForEach` at `List.cs:647` and, with `sourceLinkOptions`, `source` fetched
  List.cs from dotnet/runtime's commit (checksum matched). With
  `suppressJITOptimizations` a step out of the lambda stops in `ForEach` (647) and a step
  over moves to the loop test; a step *into* `list.ForEach(...)` lands on `ForEach`'s first
  line (640) only with `DOTNET_ReadyToRun=0` in `env` as well -- the C# extension's own
  recipe -- since precompiled code has no JMC probes. Offline evidence: engine
  `tests/symbol_server.rs` (a loopback server, a directory, a wrong PDB, just-my-code on,
  the cache, and the step with and without the setting), `symbols` unit tests. **Misses
  cached, 2026-10-24**: a PDB every configured server answered 404 for is remembered for a
  day beside the cache's PDBs (`<key>.missing`, holding the servers asked; other servers
  invalidate it), so a module the server lacks costs its round trip once a day, not every
  launch (unit test `a_miss_on_every_server_is_remembered`). Not done: vsdbg's
  `moduleFilter`; the downloads block the load callback;
  no `SymbolChecksum` header; Windows PDBs; an embedded PDB in the dll.
- Symbol search paths / `SymbolOptions`; the naive assumption is "PDB sits beside the DLL"
- **`sourceFileMap`** -- **Done 2026-10-24** (`crates/hexdbg/src/srcmap.rs`): the launch/attach setting vsdbg takes, `{ "<build prefix>": "<local prefix>" }`, for a program built in a container or on a build agent. Applied at the protocol edge only (the engine keeps the PDB's spelling): a frame's, a breakpoint's, a loaded source's path is shown under the local prefix; a path the client sends (`setBreakpoints`, `breakpointLocations`, `gotoTargets`, `source`) goes to the engine under the build prefix. Longest prefix wins, at a directory boundary only; a Windows-looking prefix compares without case and the rest of the path takes the target side's separators. A malformed map refuses the launch. Neither oracle reads the setting (netcoredbg's and sharpdbg's sources have no `sourceFileMap`), so no scenario; unit tests, a DAP check, and vscode-smoke session 8 (a breakpoint in a copy of `Goto` binds, and VS Code opens the copy).
- Decompilation fallback for frames without PDBs (ILSpy's `ICSharpCode.Decompiler`, MIT)
- Windows (full) PDB support — only if .NET Framework ever lands (§F)

### E. Execution control

- **Set next statement** — `SetIP` / `CanSetIP`, DAP `goto` / `gotoTargets`.
  Frequently the #1 requested debugger feature. **Done 2026-10-24** (`engine/src/goto.rs`,
  `Controller::goto_targets` / `goto`; `supportsGotoTargetsRequest`). A target is a visible
  sequence point of the line (`PortablePdb::statements_on_line`: every point *starting* on
  it -- a `for` header is three -- else the points whose span covers it; nothing moves down,
  unlike a breakpoint), with an id that names (module, method, IL offset) for the session.
  `gotoTargets` carries no thread, and VS Code's "Jump to Cursor" sends `goto` for the
  focused frame's thread (read from 1.138's workbench bundle), so the stopped thread's top
  method is preferred: a line a lambda shares with its statement offers the one `goto` can
  move to; the cursor's column, which VS Code always sends, narrows to the statement it is
  in (otherwise VS Code shows a pick of the labels, which are the statements' text). `goto`
  moves the top frame only (the runtime's rule: `CordbJITILFrame::SetIP` refuses a non-leaf
  frame) and only within its method: **measured, without that check the runtime accepts
  another method's IL offset as an offset into this one and moves the thread**. Then
  `CanSetIP`, `SetIP`, and the stop is re-established in place (DESIGN.md §4): new
  generation, every frame/value handle dropped, `$returnValue` gone, `stopped` reason
  `goto` after the response. Refusals are the runtime's HRESULT, named and in words;
  measured on linux-x64: into a catch `CORDBG_E_CANT_SET_IP_INTO_CATCH`, into a finally
  `..._INTO_FINALLY`, out of a catch or finally `..._OUT_OF_CATCH_ON_WIN64` /
  `..._OUT_OF_FINALLY_ON_WIN64` (handlers are funclets on every .NET 10 target), on an
  exception stop `CORDBG_E_SET_IP_NOT_ALLOWED_ON_EXCEPTION`. From mid-statement (after a
  step out) `CanSetIP` answers `CORDBG_S_BAD_START_SEQUENCE_POINT`, a success: the thread
  is moved and the console says so. Neither oracle implements it (netcoredbg does not
  advertise the capability, sharpdbg sets it false), so there is no difftest scenario: the
  evidence is `engine/tests/goto.rs` on the new `corpus/Goto` (two tests, each part shown to
  fail with its half switched off) and vscode-smoke's session 6 (the real "Jump to Cursor").
  Not done: the other two machines are unmeasured (the out-of-handler codes assume
  funclets); a target in a method version replaced by Edit and Continue is the runtime's
  `CORDBG_E_SET_IP_IMPOSSIBLE`, untested. (`instructionPointerReference` is sent since
  2026-10-24, `disassemble` below.)
- Data breakpoints (`dataBreakpointInfo` / `setDataBreakpoints`). **Read from the runtime source 2026-10-24 (v10.0.13), not measured:** CoreCLR's managed data breakpoints (`FEATURE_DATABREAKPOINT`: `DebuggerDataBreakpoint`, the `DB_IPCE_DATA_BREAKPOINT` event, `ICorDebugManagedCallback4::DataBreakpoint`) are Windows x86/x64 only -- `controller.cpp` has `#error Not supported` under `TARGET_UNIX` and for every other architecture. The debugger sets the hardware registers through the thread context (`Dr0`-`Dr7`), and the runtime turns the single-step exception into the callback. So this is a Windows-machine task, and on Linux and macOS there is nothing to call.
- **Instruction breakpoints, `disassemble`, `instructionPointerReference`** -- **done
  2026-10-24** (`engine/src/disasm.rs`; `supportsDisassembleRequest`,
  `supportsInstructionBreakpoints`). Every frame of jitted code carries its native IP
  (`ICorDebugNativeFrame::GetIP`, a native offset, placed in the code's chunks from
  `ICorDebugCode2::GetCodeChunks`, so hot/cold split code is two regions). `disassemble`
  decodes the JIT's code around `memoryReference + offset`, `instructionOffset` rows away, and
  answers exactly `instructionCount` rows. **Only code the engine can name is decoded**:
  CoreCLR's ICorDebug has no address-to-method lookup (`ICorDebugProcess6::GetCode` would be
  it, and `CordbProcess` does not implement `ICorDebugProcess6`, read in `di/rspriv.h`), so the
  known code is every frame of the walked threads plus the jitted code of the methods their IL
  calls (`MethodDef`, a `MethodSpec`'s method, a `MemberRef` by type full name and method name
  in the loaded modules). Every other byte is a `??` row with `presentationHint: "invalid"`,
  one per byte at its own address: x86 cannot be decoded backwards, and decoding from a guessed
  start shows instructions the processor never runs. A row carries its bytes (read through
  `ICorDebugProcess::ReadMemory`, which hides our breakpoint patches), Intel-syntax text
  (iced-x86 1.21; arm64 through yaxpeax-arm 0.5, **unverified against a live process -- this
  box is linux-x64; a unit test on known encodings is the only evidence**), DAP's `symbol` --
  **the method the instruction is in**, which is what DAP defines `symbol` as; VS Code 1.138
  does not show it -- and, where the IL-to-native map gives an IL offset and the PDB a visible
  sequence point at or before it, `location`/`line`/`column`/`endLine`/`endColumn` (none in
  the prolog, the epilog or a hidden point). **A call is named only where it provably lands**:
  its target followed through the program's memory -- an indirect call's cell, then up to four
  unconditional jumps (a precode's `jmp [rip+x]` and its cell) -- and named, in the instruction
  text as `call ...  ; Ns.Type.Method(...)`, only when it arrives exactly at a known method's
  entry; never from the IL token alone (the brief asked for the name as `symbol`; DAP's
  `symbol` is the row's own location, so the target went into the text, as Visual Studio shows
  it). Measured: a call to a method not yet jitted lands in the prestub and is not named (the
  corpus calls `Add` once first for that reason); the interpolated string's calls into
  CoreLib (`DefaultInterpolatedStringHandler`) are not named either -- unexplained, not
  investigated. Instruction breakpoints: `ICorDebugCode::CreateBreakpoint` on the method's
  **native** code object takes a native offset (`CordbCode::CreateBreakpoint`: "if this is a
  native code object, units are bytes of native code"), and the runtime binds it (measured:
  stops mid-line at a `call`). An address binds only at a stop, in known code, at an
  instruction's first byte; otherwise unverified with why. A hit is matched by COM identity
  (the callback hands back the object `CreateBreakpoint` made), because its native offset can
  equal an IL offset of the same method (with the identity match switched off the test's stop
  came back as the line breakpoint's, `Breakpoint([1])`); reported as `instruction breakpoint` when every id hit is one;
  `condition` and `hitCondition` as on a line. Neither oracle implements any of it (netcoredbg
  and sharpdbg advertise none of the three capabilities; their sources have no handler), so no
  difftest knob; frames gain a field difftest does not capture (`basics`, `stepping` re-run
  green). Evidence: `engine/tests/disasm.rs` on the new `corpus/Disasm` (rows tile the code and
  their bytes are `readMemory`'s; the row at the IP has the frame's line; the call names `Add`;
  `??` rows before the method; a step of one instruction three ways; an instruction breakpoint
  mid-line, its refusals, re-set and clear -- each test shown failing with its half switched
  off), unit tests of both decoders and of the row window, and vscode-smoke session 11, where
  **VS Code's own disassembly view** sends the requests. Not done: arm64 run live (and its
  calls, which go through a register, are not followed); a method reached only by address
  (no frame calls it) stays `??`; instruction breakpoints set before a stop, or surviving a
  re-JIT, are not rebound; `resolveSymbols` is ignored (names are always resolved).
- **`readMemory` / `writeMemory`, and `memoryReference`** -- **done 2026-10-24**
  (`engine/src/memory.rs`; `supportsReadMemoryRequest`, `supportsWriteMemoryRequest`). A
  variable, an evaluation and a set's response carry a `memoryReference` (`0x` and hex, sent
  only to a client that says `supportsMemoryReferences`) where the value has bytes in the
  program: a reference's target -- an object's start (its method table pointer), an array's
  first element and a string's first character (`ICorDebugProcess5::GetArrayLayout`, so an
  empty array's too) --, a value type's home (`ICorDebugValue::GetAddress`: a struct, a
  primitive or an enum local, a field inside its object), a `ref`'s referent's, a pointer's
  pointee (DAP's own rule for pointers); none for null, a value in a register, or one the
  debugger computed. `readMemory` (`ICorDebugProcess::ReadMemory`, which hides the
  debugger's own breakpoint patches) reads the whole range, and where that comes back short,
  page by page; it answers the readable prefix and reports **the rest of the request** as
  `unreadableBytes`, not just the gap: VS Code 1.138 (read from its bundle) takes `data`
  to cover `count - unreadableBytes` and pads it with zeros, so a gap followed by readable
  memory would be shown as zeros nobody read. At most 16 MiB a request; only while stopped. **`writeMemory`
  is offered, restricted** (decided here, the brief's call to make): a debugger that
  corrupts the GC heap silently is worse than one that refuses, and a byte-level write can
  do that in three ways -- a reference the GC then follows, a runtime header (method table
  pointer, array or string length), or an address that a GC moved another object onto.
  So a write is accepted only when every byte it changes lies inside a region **this
  stop** handed out as a memory reference **since the program last ran code** (every
  func-eval forgets them, a resume or a `goto` drops the table), and that region holds
  only primitives, enums and structs of those (`GetTypeLayout` / `GetTypeFields`, which
  give a `Span`'s `ref` field as `BYREF`): a primitive or reference-free struct's home, a
  field's home, the elements of an array of those. Refused, each with its reason: an
  object as a whole, an array of references, a struct holding one, a string's characters
  (immutable, and a literal is interned -- one object for every use of that text), a
  pointee (no known type or extent), a range running past its value, an address no value
  of this stop names. All or nothing whatever `allowPartial` says; after a write the adapter
  sends `invalidated` (`variables`) to a client that supports it. Neither oracle implements
  either request (measured 2026-10-24: netcoredbg's and sharpdbg's `initialize` responses
  carry neither capability, and neither sends `memoryReference`), so there is no difftest
  knob; adding the field moves no captured row (difftest captures named fields;
  `collections`, `shapes`, `basics` re-run green). Evidence: `engine/tests/memory.rs` on the
  new `corpus/Memory` (every read byte for byte, every accepted write printed back by the
  program, every refusal class), `memory.rs`'s unit test of the page walk with a hole, and
  vscode-smoke's session 8, where **VS Code's own `vscode-debug-memory` file system** (what
  "View Binary Data" opens) sends the reads and the write. Not done: a `memory` event when
  a `setVariable` changes bytes a memory view shows; writing a boxed value's data through the
  box's reference; the other two machines are unmeasured (layout offsets are the runtime's,
  not assumed, but nothing has run there).
- Thread freeze / thaw; thread names
- Parallel stacks / async causality chains. **The async half done 2026-10-24**
  (`engine/src/frames.rs` `async_callers`, wired in `Stopped::walk`): a stop inside an async
  method whose continuation resumed on a pool thread lists, below the physical frames, the
  awaiting callers as `[Async] Ns.Type.Method(params)` frames at the await each is suspended
  on -- the logical stack Visual Studio shows. A heap walk, no call made in the program, so
  valid in every func-eval mode: the state machine's `<>t__builder.m_task` (in .NET Core the
  `AsyncStateMachineBox` itself), its `m_continuationObject` -- another box (its
  `StateMachine`), an `Action` (its target), an `AwaitTaskContinuation` under a captured
  context (`m_action`), a `ContinuationWrapper`, a `List<object>` (the first registered), or a
  combinator's promise that is itself a task (`Task.WhenAll`'s, followed to whoever awaits it)
  -- and per awaiting state machine its kickoff method (PDB `StateMachineMethod`; without a PDB
  the method whose `[AsyncStateMachine]` names the type) and the statement of the await its
  `<>1__state` indexes in the PDB's `AsyncMethodSteppingInformation`. **That index is
  measured, not assumed**: `corpus/AsyncChain` suspends `Outer` on its third await (after one
  in a `try` and one in its `finally`) and `Middle` on its second; with the first await always
  taken instead, the test fails on both lines. Its locals are the state machine's fields
  (the live `MoveNext` mapping, scoped at the yield offset), readable through `scopes`,
  `variables`, `evaluate` and `completions`; it is not a live frame, so `stepInTargets`
  refuses it in words, and stepping, `goto` and a step's depth count physical frames only
  (DESIGN.md §7 says why there is no `presentationHint`). **Evidence:** sharpdbg reconstructs
  the same frames (its `SyntheticAsyncCallerFrames`), and on the new `asyncchain` scenario its
  three callers at `inner` agree with hexdbg's line and column for line and column; at
  `fanned` it lists none, because it does not look through `WhenAll`'s promise, where hexdbg
  lists `Main`. On `nc-asyncstepping` the two agree at the four steps short enough to show the
  frame (`Main`, lines 40/43/46/47). `asynciter`'s `after_await` stop races `Main`'s
  registration after `Task.Yield` (sharpdbg's frame was recorded coming and going there), so
  hexdbg's 6 or 7 frames are both `flaky`. Tests: `engine/tests/async_stack.rs` (the chain
  names and lines, paging, the callers' locals and an evaluation under `never`, the refusal,
  the `WhenAll` hop; each part shown to fail with its half switched off), vscode-smoke session
  3 (the real client's own fetch lists the frame; its locals and an evaluation). **Not done:**
  the parallel-stacks half (every thread's and every pending task's chain as a tree); an
  async iterator, or any await on an `IValueTaskSource` rather than a task, ends the chain
  (its continuation lives in `ManualResetValueTaskSourceCore._continuationState`, not in a
  task); the `SynchronizationContext`/`TaskScheduler` continuation shapes, a `List` of
  several awaiters and the no-PDB naming are in the walk but untested; a frame past the
  20th is cut off in difftest's captures like any other.
- Multi-process: `dotnet run` launching a child, attach-by-name (**attach by `processName` done 2026-10-24**, `engine::procs`: the executable's name or, under `dotnet`, the assembly's; one match or a refusal naming them; Linux and macOS), auto-attach to children (**done 2026-10-24**, §4F "Child processes")

### F. Targets & transports

- **Dump / post-mortem** — a *different engine*. ICorDebug is live-process; dumps go
  through ClrMD (`microsoft/clrmd`, MIT). Second backend behind the same front end.
- **.NET Framework / desktop CLR** — needs `mscordbi` + full-PDB reading. Decide
  whether it is in scope at all. Default: no.
- **Remote transports** — `pipeTransport`. vsdbg's SSH / docker story is a real reason
  people stay on it. sharpdbg lacks this too (their issue #14).
  **`hexdbg --server[=PORT]` done 2026-10-24** (`dap::serve_tcp`): DAP over TCP, netcoredbg's spelling and its default port 4711 -- what a client's `debugServer` connects to, and with an `ssh -L` forward the remote half of the story. Bound to loopback only (the protocol launches programs; exposing it is the forward's decision), one session at a time, each with an engine of its own. `pipeTransport` itself needs nothing from the adapter: the client runs `ssh host hexdbg` and speaks DAP over its stdio. Checked by hand with two sessions in a row over one port (launch, stop, evaluate, disconnect); `crates/hexdbg/tests/server.rs` runs the binary with `--server=0` (any free port, printed on stderr) and two `initialize`/`disconnect` sessions over it.
  **`pipeTransport` done 2026-10-25 in the VS Code extension** (`vscode-extension/extension.js`, the C# extension's setting and names): the adapter descriptor runs `pipeProgram pipeArgs... debuggerPath --interpreter=vscode`, with `quoteArgs` (default on) quoting an argument with a space for an ssh-like far-side shell, and `${command:pickRemoteProcess}` lists the far side's processes through the same pipe. The adapter reads nothing of it (`settings.rs` `EDITOR`, so it is not named as ignored). Checked by the extension's VS Code test through `test/fake-ssh.sh` (one command string to a shell, as ssh's far side) against a debugger path with a space: stops at the breakpoint; unquoted, the far side's shell answers 127. Not measured over a real ssh or docker -- none in the container.
- Startup-suspend / wait-for-debugger (`DOTNET_DefaultDiagnosticPortSuspend`) -- **attach to it done 2026-10-24 (Linux)** (`launch::paused_at_startup`, `launch::resume_runtime`): a process started with `DOTNET_DefaultDiagnosticPortSuspend=1` has its runtime loaded and its debugger not yet initialised -- the pause precedes `InitializeDebugger` in `EEStartup` (read from `vm/ceemain.cpp` at v10.0.13) -- so `DebugActiveProcess` refused it (`0x80131C08`, `CORDBG_E_TIMEOUT`: no transport to open, measured). Recognised by the flag in its environment, its open diagnostics socket and no `.NET Debugger` thread yet (measured: a paused process has two runtime threads, a running one seven), it is attached the way a launch is: registered for the runtime's startup, then released with the diagnostics protocol's `ResumeRuntime`, so the program is caught before its first line. Engine test `suspended.rs` (a breakpoint at the top of `Main` is hit; with the path off the attach fails). Not done: macOS (no `/proc`), Windows, and a process paused through a named `DOTNET_DiagnosticPorts` entry rather than the default port.
- **Child processes** (Phase 7 multi-process) -- **done 2026-10-24** for Linux, as a launch
  or attach setting `autoAttachChildProcesses` (**default false here; js-debug's
  `autoAttachChildProcesses` defaults to true, vsdbg has no such feature -- the default is
  the user's call**). A .NET process the debuggee starts, directly or through processes that
  are not .NET (`Process.Start("dotnet", "Child.dll")`, `dotnet run`, a test host), is noticed
  from `/proc` (`engine/src/children.rs`: the tree every 1 ms when the newest pid has
  changed, every 50 ms otherwise), registered for with dbgshim's `RegisterForRuntimeStartup`
  -- nothing attaches -- and held in the startup callback, transport up and no managed code
  run; the adapter sends `startDebugging` (an `attach` to its pid with the parent's debugging
  settings and a loopback rendezvous, `crates/hexdbg/src/children.rs`); VS Code opens a child
  session with a second adapter, which attaches and says so; the hold is released and the
  child's breakpoints bind before its `Main`. DESIGN.md §5 records the four measured facts:
  a registration in one process holds a runtime for a debugger in another; the window from
  fork to transport is 10-18 ms (1 ms look: 40 of 40 caught, 1 of 40 missed under four busy
  loops); dbgshim calls back at once, holding nothing, when the transport is already up, so a
  child first seen so is announced **found late** (attached running; the console says its
  early code was not debugged); and a runtime whose announcement was answered waits for a
  debugger forever, so a child no session attaches to is attached-and-detached once and runs
  on. **Evidence:** neither oracle has the feature (netcoredbg, sharpdbg: no
  `startDebugging`, no child-process code). Tests: `engine/tests/children.rs` (caught at
  startup and stopped on `Main`'s first statement by a second engine, nothing printed;
  abandoned and let go; not watched unless asked; a child already running found late; the
  first, second and fourth fail with the watcher, the hold's let-go or the watcher off),
  corpus `Children/Parent` + `Children/Child`, unit tests of the tree walk, the inherited
  configuration and the rendezvous token; vscode-smoke session 14 (VS Code receives
  `startDebugging`, opens the child session as the parent's child, which stops at the child's
  breakpoint with its arguments readable; fails at the `startDebugging` wait with the watcher
  off). **Not done:** macOS is built on `ps` and not run (no pid counter: a 50 ms look, fewer
  children caught at startup); Windows not built (the console says so); the child session's
  `exited` code is 0 as for every attach (its parent reaps it; the parent's session has the
  real one); the terminate-on-disconnect of a launched parent's child is the launch path's
  and not driven by a test; a runtime that goes from its transport to its announcement in the
  microseconds between the watcher's look and its registration would be announced as caught
  though not held (not seen); an abandoned child's let-go session leaves an idle controller
  thread behind.
- **Explicitly out of scope**, so nobody wanders in: Mono / Unity (different wire
  protocol), Blazor WASM (different protocol again).

---

## 5. Engine vs. wrapper — where the agent surface actually lives

**Not a separate project. A second front door on the same engine.**

Five MCP wrappers already exist (§1) and none has a moat, because spawning netcoredbg
and relaying stdio DAP is a weekend. They are all bottlenecked on engine quality, not
on wrapper design. So the agent surface ships as a package (in-process host) on our
engine, and earns its place only by doing what a stdio-DAP wrapper structurally cannot:

1. **No round-trip tax.** DAP expands variables lazily because a human clicks a
   triangle. An agent wanting a 4-level object graph pays dozens of request/response
   cycles and re-parses JSON each time. In-process it is one call.
2. **Token budgeting as a first-class concern.** Render the frame once —
   `DebuggerDisplay`-formatted, `TypeProxy`-resolved, truncated to a budget, as text
   the model can read. DAP has no concept of this; it was designed for a treeview.
3. **Trace-collect instead of stop-and-look.** The highest-value agent operation is
   not stepping, it is *"hit line 47 four hundred times, give me a table of
   `order.Total` and `discount`"* — automated printf-debugging with no source edit.
   Built on logpoints (§4A) + hit counts + collection. No DAP client exposes this as
   one operation because no human wants it that way.

**Amplification risk.** Rule §8.1 exists because a debugger that reports a wrong value
lies rather than crashes. Put an agent on the other end and *nobody eyeballs the value
at all* — the lie propagates into code edits at machine speed. Every argument for
Phase 0 before features gets stronger here, not weaker.

**First cut, 2026-10-24 — experimental** (`hexdbg/DESIGN.md` §11 has the record and the
questions it leaves for the user). Points 1–3 as engine requests on `Engine`:
`Request::Snapshot` (the top frames, their locals opened to a depth, as text cut to a
character budget with a marker) and `Request::Trace` (a line's hits collected as rows of
expression values, refusals as cells, no visible stop, until `max_hits` or the exit); and a
second front door, `hexdbg mcp`, an MCP server over stdio (revision 2025-11-25) with seven
tools. The amplification risk is answered by construction rather than by a second check:
a snapshot is the variables tree read through the same `variables` path a DAP client's
expansion takes, and a trace's cell is a logpoint's hole, through the same function --
there is no second renderer, so every value an agent reads is one the harness's paths
produce. Its test compares a snapshot with the tree built request by request. No difftest
scenario: neither oracle has either operation.

---

## 6. Phase 0 — differential correctness harness

> **Under way. The harness lives in `difftest/` (own repo); see `difftest/README.md`.**
> §6.1 is complete — two independent oracles, netcoredbg and sharpdbg — and §6.2 and
> §6.3 are done; §6.4–§6.6 are outstanding. Progress and what it has measured: §6.7 below.

**The load-bearing phase.** The working method is frontier-model-assisted development
at a volume that cannot be reviewed line-by-line by one person. The only thing that
makes that safe is an oracle that catches a wrong value automatically.

**6.1 Differential harness (build this first).** Same test program, same breakpoint,
same expression → run against **our engine, netcoredbg, and sharpdbg** (both MIT, both
installable, both wrong in *different* places than we will be) and diff the DAP
responses: `stackTrace`, `scopes`, `variables` trees, `evaluate` results, breakpoint
resolution lines. Divergence is a triage item, not automatically a bug — record an
adjudication per divergence.

This is the pricing-equivalence pattern (differential fuzzer + recorded replay)
pointed at a debugger. Reuse the shape.

**6.2 Generated corpus.** Programs spanning: generics and nested generics, nullable
value/reference types, `async`/`await` state machines, iterators,
`record` / `struct` / `ref struct`, the BCL collections, `Span<T>`, tuples,
`DebuggerDisplay` / `TypeProxy` / `Browsable`-annotated types, deep and cyclic object
graphs, large collections (paging boundaries), exceptions in flight.

**6.3 Port netcoredbg's test-suite.** MIT; must preserve their copyright and
attribution. **Done for the tests the harness can compare — see §6.8.** The framing above was wrong on two counts and is
corrected there: it is 86 directories, not 95, and it is not MI-driven — 30 of them are
already DAP (`VSCodeTest*`), so most of the MI→DAP translation budgeted for here was
already done upstream. The real work is turning netcoredbg's C# test *scripts* into
difftest scenarios, which is mechanical because both projects independently landed on the
same "annotate the debuggee with a named breakpoint marker" design.

**6.4 CI matrix.** **Built 2026-09-01 — `.github/workflows/difftest.yml`; see §6.10.**
`win-x64`, `linux-x64`, `linux-arm64`, `osx-arm64` × .NET 8/9/10,
green on every PR. Sanitizers (ASan / TSan / UBSan) if any native code lands. Fuzz the
DAP JSON front end. Flake quarantine + deterministic timing harness — debugger tests
are racy by nature.

**6.5 macOS signing / entitlements pipeline** (see §0). Do it now; it gates everything
on that platform. **Attempted 2026-08-31 and the gate is not there — see §6.9.** Attaching
and driving ICorDebug on macOS/arm64 needs no entitlement, no Developer mode and no root.
What remains under this heading is genuinely release work, not Phase 0 work: hardened
runtime, Developer ID signature and notarization so a *distributed* binary runs on someone
else's Mac. Reclassified to §6.6, and the reason to "do it now" is spent.

**6.6 Release automation**, reproducible builds, signed binaries — including the macOS
hardened runtime, Developer ID signature and notarization reclassified here from §6.5.

**6.7 Progress — 2026-08-31.** `difftest/` drives **two** debuggers over DAP
(`--interpreter=vscode`) — netcoredbg 3.2.0-1092 and sharpdbg `c182eb2` — capturing
`stackTrace` / `scopes` / a depth-limited `variables` tree / `evaluate` / breakpoint
resolution, normalising, diffing and triaging. Six scenarios, three arms
(netcoredbg/net10, netcoredbg/net9, sharpdbg/net10), green.
`python -m difftest.run scenarios/*.json`.

Done: **§6.1** including the second oracle, and **§6.2** — generics and nested generics,
nullable value/reference types, tuples, iterator and async state machines, records and
structs, the presentation attributes, BCL collections, `Span<T>` ref structs, paging
boundaries, cyclic graphs, an exception in flight.

Outstanding: **§6.6** release automation alone. **§6.4** is built (§6.10) and **§6.5** is closed by §6.9. Stepping is captured as of 2026-08-31 --
`scenarios/stepping.json`, a step script per breakpoint, each landing named by its marker
-- and netcoredbg's four stepping tests were ported to use it on 2026-09-02. As of
2026-09-04 `setVariable`, exception filters, function breakpoints, the thread list,
conditional breakpoints, the `setBreakpoints` script, breakpoints set into a running
process and attach are all captured too (`difftest/README.md`, one section each). The
platform axis (§6.9's `crossdiff`) ran on real Windows and macOS archives on 2026-09-05
and its 25 divergent pairings were triaged the same day (`difftest/README.md` "The
platform axis, triaged": two harness defects, seven address-noise rules, three oracle
behaviours that differ by platform, one race, one class of 19 waiting for a second Mac
run). Later that day source path resolution became a captured surface and the one
DAP test the porter had refused, `VSCodeTestSrcBreakpointResolve`, was ported (26 of 28;
`difftest/README.md` "Source path resolution"). Still uncovered: logpoints,
multi-thread, multi-process.

**The first stepping run found a §5 failure worth naming here.** netcoredbg's `stepIn`
does not enter a property getter: stopped on `total += box.Value;` it lands on the next
statement, having executed `public int Value => seed + 1;` without ever showing it.
sharpdbg steps into the getter and back out. The obvious reading was accessor filtering, so
the run was repeated with `justMyCode: false`: **netcoredbg behaves identically**, so it is
unconditional rather than the configurable policy Visual Studio exposes, and a DAP client
has no way to ask for the other behaviour. An agent that asks to step into an accessor is
carried past it and told nothing -- a wrong answer to the question it asked.

**The caveat that mattered is closed.** Until 2026-08-31 only one adapter existed, so the
diff was netcoredbg against *itself* across runtimes — that proved the machinery, not
netcoredbg's correctness, and the suite being green partly reflected it. Adding sharpdbg
took the same six scenarios from 0 divergences to **441**, every one adjudicated: 197
recorded as `gap` (a real difference, one arm genuinely worse, deliberately not blessed)
and 244 as `expected`. Full write-up in `difftest/README.md`; what it changed here:

* **§4C is measured, not asserted.** sharpdbg honours `DebuggerDisplay`, `DebuggerTypeProxy`
  and `DebuggerBrowsable`; netcoredbg honours none. `[DebuggerDisplay("{Amount} {Currency,nq}")]`
  → `12.5 USD` against `{Shapes.Money}`. There is now a working reference implementation
  to diff our engine against rather than a baseline of nothing.
* **§4B is wider than believed.** netcoredbg's evaluator fails array `.Length`,
  `Nullable<T>.HasValue`, a property through a generic, a nested tuple field, and `Span<T>`
  indexing — while resolving `names.Count` and `chain.Next.Name`. The boundary, not the
  headline, is the finding.
* **Neither oracle is a ceiling.** sharpdbg fails `grid[1,2]` on a 2-D array, which
  netcoredbg gets; it reports a failed `evaluate` as `success: true` with the error text in
  `result`, which is the §5 agent-facing failure mode exactly; and it lists a state
  machine's explicit-interface `.Current` properties as locals. netcoredbg, for its part,
  returns already-unwound exception frames as live frames at a stop inside a `catch`.
* Two adapters make a divergence informative but cannot adjudicate one — there is no
  majority, only two opinions and a judgement recorded in a file. Our engine as a third
  arm is what changes that.

Three design points worth keeping, all learned the hard way here:

* Adjudications need **path rules** as well as value-keyed fingerprints, and rules need
  **pair scoping**. Fingerprints key on both values so a changed value stops an old
  judgement applying — but some divergences are inherently value-unstable (a native handle
  inside a `System.Type`, the raw bytes behind an `Exception` stack trace) and could never
  be fingerprinted twice. A rule without a pair glob is worse than it looks: "sharpdbg
  omits `namedVariables`" is a fact about one implementation, and a path-only rule for it
  would also suppress a real netcoredbg-vs-netcoredbg divergence on that field.
* A verdict of **`flaky`** is distinct from `expected`, and so is **`gap`**. `expected` is
  the only verdict that blesses a divergence as correct; everything else is printed
  separately so it cannot quietly become the norm. §6.4's flake quarantine arrived early;
  the `gap` files are now, in effect, a feature backlog derived from measurement.
* **Structural differences must not cascade.** The differ compared list elements
  positionally all the way down, so netcoredbg's raw `List<T>` expansion against sharpdbg's
  collection view paired `_size` with `[1]` and reported `2` vs `"beta"` as a value
  disagreement — one structural difference becoming forty bogus ones. Under `variables`,
  `children` and `scopes` the differ now reports the membership difference once and
  descends only where the names agree; ordering is still checked, and `frames` stays
  positional because a frame's name is a rendering, not an identity. This cut the raw
  divergence count by a third and, more to the point, made each remaining one true. Only a
  second implementation could have exposed it.

**6.8 The suite port, 2026-08-31.** `difftest/tools/port_netcoredbg.py` generates corpus
programs and scenarios from netcoredbg's own DAP tests. Six ported so far --
`nc-evaluate`, `nc-generic`, `nc-evalarraysindexers`, `nc-asynclambdaevaluate`,
`nc-sizeof`, `nc-extensionmethods` -- about **980 expressions against the 66 the
hand-written corpus asks**, all six running clean on all three arms. MIT; attribution in
`difftest/corpus/ported/NOTICE.md` and in every generated file.

**Triaged 2026-08-31, and now green: 1,502 divergences, every one adjudicated -- 1,353
`gap` and 149 `expected`**, in 1,082 fingerprinted entries and 20 rules. The findings are
in `difftest/README.md`; the ones that bear on this document: netcoredbg's most common
failure message is a bare `error: 0xADDR` with no diagnostic at all (207 paths), it reports
an expression that *throws* as a successful evaluation with the exception object as the
value, and it stops checking an expression once a `?.` has short-circuited -- returning
`null` for a member that does not exist. All three are §5 failures of the exact shape this
document is about: an agent reads a failure as data. sharpdbg's own §5 failure -- reporting
a failed `evaluate` as `success: true` -- is confirmed as the default path rather than an
edge case, at 189 paths.

**One finding was about the harness, not the debuggers.** sharpdbg intermittently announces
a stop with an empty stack -- roughly one run in eight -- and counted as a stop it shifted
every later stop in `nc-evaluate` by one, so BREAK4's locals were diffed against BREAK3's.
The count barely moved (1,064 against 926), which is precisely the trap §6.1's
"a divergence is a triage item" rule exists to catch: a bulk accept would have blessed
hundreds of comparisons between unrelated stops. The capture now skips such an event and
counts it, the count diverges once where it can be judged, and it is quarantined as
`flaky` for §6.4.

**§6.3's premise was wrong in a way worth recording.** It is 86 directories, not 95, and
the suite is not MI-driven: 44 are `MITest*`, **30 are already DAP** (`VSCodeTest*`) and 2
are CLI. 24 MI tests have a DAP twin; of the 20 that do not, 11 are Hot Reload and several
test MI protocol mechanics with no DAP meaning. So the MI→DAP translation budgeted as "the
largest single mechanical task in Phase 0" was mostly already done upstream. The real task
was turning their C# test *scripts* into scenarios -- and that was mechanical only because
both projects independently landed on the same design: annotate the debuggee with a named
breakpoint marker (`Label.Breakpoint("BREAK1")` against our `// BREAK: name`) and refer to
it by name.

**The expected values were deliberately not ported.** netcoredbg's expectations are
netcoredbg's own answers; `{int[5]}` for an array is an expectation in their suite and a
recorded divergence in ours. Adopting them as golden would bake this project's oracle bugs
into its own test suite.

That leaves a real hole, and it is the one §6.1 cannot close by construction: **nothing in
Phase 0 asserts an independently correct value.** Differential testing catches an arm being
wrong; it cannot catch every arm being wrong the same way. A golden-value mode is a
distinct kind of test and is not built.

**What the port cannot yet use.** It covers `evaluate` and the variables tree, because
that is what the harness captures. netcoredbg's DAP suite also exercises `setVariable`
(441 uses), stepping (345 uses, 335 `WasStep` assertions), exception-breakpoint filters
(77) and `setExpression` (22) -- ported as corpus programs, assertions dropped, because
there is nothing here to compare against yet. **Capturing stepping is now the single
biggest coverage win left in Phase 0**, and the ported programs for it are already
in place.

**Status: the ported scenarios are triaged and green** -- 1,484 divergences against
sharpdbg and 18 across the runtime axis, all adjudicated (see above). The hand-written
suite is unaffected and stays green.

**Legal caution on oracles.** netcoredbg and sharpdbg are MIT — diff against them
freely, preserve attribution for anything copied. **Read the vsdbg EULA before using
it as an oracle**; its terms restrict use to Microsoft-branded tools and may restrict
benchmarking or reverse engineering. Observing it inside VS Code to learn what *good*
looks like is one thing; wiring it into an automated differential suite is a question
to answer before, not after. Do not copy or decompile it under any reading.

**6.9 macOS / arm64, 2026-08-31.** `spike-s0/mac-smoke.sh` ran on an M4 Pro (macOS 26.6.2,
SIP enabled). Two of the three things that machine was uniquely needed for are now
answered, and one of them overturns a §0 assumption.

**The AArch64 ABI is correct.** The Rust arm compiles clean for `aarch64-apple-darwin` and
produces checksum **`0x75D522212143DBAA`** — identical to Windows and Linux — with
identical counts (`values=7669 objects=512 fields=4091 elements=3577 strings=2045`) and
`failures=0`, over two runs. `extern "system"` is AAPCS64 there, and the four
`ICorDebugManagedCallback` vtables mscordbi calls *into* are exactly where a calling-
convention mismatch would have landed; it did not. **`osx-arm64` is validated**, and
`linux-arm64` is most of the way there by proxy — Linux's own `find_coreclr` reads
`/proc/<pid>/maps` and is arch-independent, so little of that risk is left.

Fresh baseline for that machine only, never a comparison against §10's Windows numbers:
median 150.5 ms, p95 152.1 ms, peak RSS 18.8 MB, taken on battery.

**§6.5's premise was wrong, in the same way §6.3's was.** The gate it says to clear first
is not on the path. The harness attaches and drives ICorDebug with **no entitlement, no
`sudo`, no Developer mode**, ad-hoc linker-signed, SIP on. The reason is structural: on
macOS the CLR debugger transport is a pair of named FIFOs in `$TMPDIR` —
`clr-debug-pipe-<pid>-<starttime>-{in,out}`, mode 0600 — created by *every* .NET process
regardless of who started it. **Managed debugging is gated by same-user file permissions,
not by `task_for_pid`.**

Probed separately, to establish that this is a property of the transport and not luck:
`task_for_pid` on a foreign same-user process returns `KERN_FAILURE` from an unentitled
ad-hoc binary; re-signed ad-hoc *with* `com.apple.security.cs.debugger` it does not fail,
it blocks on an interactive `taskgated` authorization dialog, because
`DevToolsSecurity -status` reports Developer mode disabled (`sudo DevToolsSecurity -enable`
is the one-time fix). So the entitlement and Developer mode are prerequisites for **native
or mixed-mode** work that wants the task port — §4F territory, not Phase 0. §0 and §6.5 are
corrected in place above; the distribution half of §0's claim (hardened runtime,
notarization) is untouched and still real.

**Since verified, and §6.5 is now closed rather than answered.** The harness grew
`--attach <pid>`, which skips the spawn and goes straight to `DebugActiveProcess` — the
call the spawn path always used, so nothing downstream changed and the only question it
asks is whether the platform lets us do it to a stranger. Against a debuggee started by a
different parent it produces the same checksum, `0x75D522212143DBAA`, with no entitlement,
no `sudo` and SIP on. The FIFO explanation holds: managed attach is gated by same-user file
permissions. A debugger must not take its target down on the way out, so the attach path
deliberately owns no child to kill.

**Phase 0 itself runs on macOS/arm64 as of the same day.** Not only the spike: the whole
differential harness -- both oracles, all thirteen scenarios, hand-written and ported --
against the `osx-arm64` build of netcoredbg 3.2.0-1092 and sharpdbg `c182eb2` built from
source there. **2,101 divergences, all adjudicated, zero untriaged**, and the ported
corpus totals 1,502, *identical* to the Windows figure in 6.8. The suite was never
Windows-only; `tools/get_netcoredbg.py` was, and upstream publishes a build for every 0
target platform in the release 3 baselines against.

**The platform axis immediately found something, and it was in the harness.** Two
untriaged divergences, both an exception's rendered value: `normalize.py` stripped an
absolute path only when the whole string was one, and an exception value embeds a stack
trace, so `F:/...Program.cs:line 55` against `/Users/...Program.cs:line 55` -- plus CRLF
against LF from `Environment.NewLine` -- made every judgement about an exception value
machine-specific. **An adjudication that does not travel between machines is an
adjudication 6.4's CI matrix would re-open on every runner**, and nobody had noticed
because there had only ever been one machine. Fixed, with negative controls pinning that a
different file, line or module still diverges.

What this does *not* yet do is diff a macOS capture against a Windows one. Running the same
suite on both proves the arms behave alike there and that a judgement travels; two
debuggers that both changed behaviour on a platform would still agree and this would not
notice. Capture archival plus a cross-platform pairing is the missing piece, recorded in
`difftest/README.md` under Known limits.

**The run found two bugs, in our code, that no other platform can reach.** Both are in the
Darwin branch of `spike-s0/src/harness-rust/src/proc.rs`, which had never executed
anywhere. The first attempt failed `CreateVersionStringFromModule: 0x80070002` after naming
the *8.0.18* runtime for a debuggee running 10.0.11:

* `find_coreclr` was `lsof_coreclr(pid).or_else(installed_coreclr)`, so the on-disk fallback
  answered the **first** poll of `wait_for_coreclr`'s 20-second loop. The wait never
  waited, and dbgshim was handed a module that was not in that process. **A fallback must
  not answer a poll**: *not loaded yet* (keep polling) and *cannot look* (use the fallback)
  are different answers and now have different types.
* `installed_coreclr` chose with `sort()` / `pop()` over whole paths, so the **root**
  decided rather than the version — `/usr/local/share/dotnet/…8.0.18` sorts after
  `~/.dotnet/…10.0.11`, and "10" sorts before "8" as text anyway. Now sorted on the numeric
  components of the version directory.

Neither can fire on Windows or Linux, which read the real module list (Toolhelp32,
`/proc/<pid>/maps`) and have no fallback at all. This is the §6.1 argument applied to a
platform axis instead of an implementation axis: **the second platform is an oracle for the
first**, and a code path that exists on one target only gets no differential coverage until
that target is actually run. §6.4's CI matrix is what makes that permanent — `osx-arm64` is
already in its list.

**6.10 Stepping ported, the CI matrix, and the platform axis — 2026-09-01.** Three things
landed together on the Mac, and each one answers a question §6.4 would otherwise have had
to discover on a runner.

**The stepping port (§6.3, the half that was left).** A stepping test's assertions live in
its `Label.Checkpoint` chain: each block asserts where the last step landed and issues the
next, naming its successor -- so the chain **is** the script, and the port is a walk of
`from` -> `to`. It has to be a walk rather than a read in file order, because a block sits
next to the code it steps through; a walk that stopped early would port a fraction of the
test and still run green, so an unreachable block is a hard error. Four tests, **342
steps**: `VSCodeTestStepping` (131), `NoJMCNoFilterStepping` (152), `AsyncStepping` (45),
`NoJMCAsyncStepping` (14). `justMyCode` and `stopAtEntry` come from each test's own launch
request -- they exist in JMC/no-JMC pairs and the whole point of the pair is that the same
steps land differently. The `WasStep` markers were **not** carried across, for the reason
§6.8 gives about expected values: a `WasStep` marker is netcoredbg's own answer about where
its stepper lands, and §6.7 already recorded one place that answer is wrong.

**657 divergences, all adjudicated, and one distinction is the whole triage.** The async
continuation stack differs between .NET 9 and .NET 10 -- `Task.RunContinuations` against
`PortableThreadPool.WorkerThread.WorkerThreadStart` -- and **three runs produced exactly 472
every time**. That stability is the judgement: it is a real runtime difference, recorded as
value-keyed entries which re-open if the composition changes. The visually identical
divergence in the hand-written `stepping` scenario is a *race*, load-sensitive at about one
run in seven, and had to be a rule, which cannot re-open. Same region of the stack, opposite
character, opposite treatment.

**sharpdbg does not honour `stopAtEntry`**, so it never runs a ported step script at all --
it runs to the first breakpoint, or, where a test declares none, to program exit without
ever stopping. Confirmed in source rather than inferred:
`src/SharpDbg.Application/DebugAdapter.cs:359` parses it into `LaunchInfo.StopAtEntry` and
nothing reads that property back. **For our engine `stopAtEntry` is not optional**: a client
that asks to stop at entry and is carried into the program cannot set anything up before
`main` runs, which is the §5 shape again. Recorded as `gap`; the fix belongs upstream, not
in our copy, because an oracle we have patched is no longer independent evidence.

**The counter-result is worth as much as the finding.** netcoredbg is self-consistent across
.NET 9 and .NET 10 over 131- and 152-step chains: **zero** divergences on the runtime axis.
For a surface this timing-sensitive that is not a foregone conclusion.

**§6.4 is built.** `.github/workflows/difftest.yml`: all four §0 target platforms, both
oracles restored on each, both runtimes, plus the differ's own controls as a fast separate
job. Two omissions are stated in the file rather than left to be found — .NET 8 is missing
because the corpus does not target it, and adding the row would only produce a build error
(that is a corpus change, not a CI change); and flakes are handled by adjudication rather
than retry, because re-running until green is how a real regression is mistaken for a race.

**The platform axis exists now, and §6.9's gap is closed.** `difftest.crossdiff` compares
each arm against **itself** across platforms, offline, from two `--dump` archives, judged in
its own `adjudications/platform/` tree. Running the suite on four platforms proves each arm
agrees with the *other arm* there; it cannot see one debugger answering differently on macOS
than on Linux, because both arms move together and every row stays green. CI's
`crossplatform` job does exactly this with the uploaded captures.

**Verified on a cold boot, 2026-09-01: 17 scenarios, 2,760 divergences, every one
adjudicated, all green.** By the end of that day, on Windows: **32 scenarios** (25 of
netcoredbg's 28 DAP tests ported), **3,437 divergences, all adjudicated, all green**, with
`setVariable`/`setExpression` captured and one non-differential check (a set's response
against its read-back). `difftest/README.md` has the findings; `NEXT.md` the state.

---

## 7. Sequencing

Each phase is many features, but **one feature at a time**, each with tests.

**Phase 0 — Correctness harness.** §6. No user-visible features. Do not skip.
**Started 2026-08-30, essentially complete 2026-09-01** — `difftest/`; §6.1 through §6.5
done, two oracles diffed on two platforms, **32 scenarios and 3,437 divergences all
adjudicated and green**; see §6.7 through §6.10. **§6.5 is answered rather than done**
(§6.9): its gate does not exist for managed debugging. **§6.6 (release automation) is the
only Phase 0 item still outstanding**, and it is the one that can wait, because nothing is
being released yet.

**Phase 1 — Engine core + protocol surface.** Launch / attach, breakpoints, stepping,
stacks, scopes. Then §4A cheapest-first: logpoints → `hitCondition` →
`breakpointLocations` (**these three done 2026-09-25**) → `modules` / `loadedSources` → `source` (**done 2026-10-24**, `source` for embedded source only) → exception options →
`completions` → `stepInTargets`. **Started 2026-09-01 — `hexdbg/`, design in
`hexdbg/DESIGN.md`. Milestone 1 delivered the same day: launch, `stopAtEntry`, source
breakpoints, stacks, scopes, values, stepping and a member-access evaluator, as a DAP
binary that is now the third arm in `difftest`; `basics.json` and `stepping.json` are
green with it and every divergence between it and the oracles is adjudicated. Milestones
2 and 3 followed the same day: all seven hand-written scenarios plus `nc-generic` and
`nc-variables` green, `set` implemented under C#'s implicit-conversion rules.** Attach and
the rest of the ported suite are the open core items; `NEXT.md` has the order.

**Phase 2 — Value presentation.** §4C. `DebuggerDisplay` first — best
visible-quality return in the project, and the precondition for the agent surface
being useful at all. Then `TypeProxy`, collection views, hex, `$exception`,
`$returnValue`. **Started 2026-09-05 with `$exception`**, out of order, because every
exception scenario already carried the judgement to score it against (`difftest/README.md`
"Phase 2 begins"). **`DebuggerDisplay` landed the same day**, measured shape by shape
against sharpdbg, the only arm that honours it, through a corpus program and scenario of
its own (`difftest/README.md` "`DebuggerDisplay`"): five sharpdbg defects came out of the
comparison and a fragment needing func-eval falls back to `{Ns.Type}` until Phase 3.
`Browsable` landed the same day, and **collection views with the `Raw View` node on
2026-09-06** (`difftest/README.md` "Collection views, and the `Raw View` node").
`TypeProxy` moved to Phase 3, where its func-eval lives. **The evaluator then gained
`list.Count` and `list[2]` off the back of the view** — no func-eval, because the count and
the element are in fields it already reads; positional indexing is restricted to `List<T>`
because `d[0]` on a dictionary is a key lookup and the other containers have no indexer.
Note the gap `Browsable` left is **not** closed by any of this, and — measured 2026-09-10 —
not by an object-level `Raw View` either: sharpdbg's `Raw View` honours `Never` exactly as
its expansion does and exists to escape a `[DebuggerTypeProxy]`, so `Shapes.Bag` is a leaf
because its `Count` is a property and its `Total` lives on a proxy, both Phase 3, and the
node has no trigger in hexdbg until the proxy does (`difftest/README.md` "The `Raw View`
that was not the fix"). **`SortedList<K,V>` landed 2026-09-10** (`Layout::Parallel`, two
arrays in key order; the slot past `_size` measured stale and left unread). Next on this
phase, all small next to the evaluator's 2,517 recorded gaps: hex and decimal formatting,
`$returnValue` and `$exception` in `evaluate` (**both done 2026-10-04**, §4C), and a
`Static members` node — that last one entangled with the property gaps at the same paths. A key-based `dict["c"]` wants the real
evaluator or a deliberate comparer check, not a rendered-key match.

**Phase 3 — Expression evaluator (B3, decided 2026-09-10, in Rust).** A Rust expression
parser with Roslyn as an offline oracle, a binder over the engine's metadata, a Rust CIL
interpreter over debuggee memory for methods that already exist in the debuggee, func-eval
as the fallback; the user's expression walked as our own AST, nothing compiled. Plan,
milestones and the fan-out rule in `hexdbg/EVALUATOR.md`. Gate on the lambda / LINQ
watch-expression test in §4B. **Kick-off 2026-09-11. M0, M1 (parser) and M1b (primitive
evaluation) done 2026-09-12; M2 (properties) done 2026-09-13, both halves**; the two crates
exist, the parser agrees with Roslyn over 1,393 expressions, the primitive evaluator agrees
with it over 5,110, and the engine answers literals, operators, casts and `sizeof` without a
func-eval. **M2 is where the CIL interpreter first runs debuggee IL, and it runs it with no
func-eval, no allocation and no type initializer forced** — `DebuggeeMemory::call_out`, the
one door a real `ICorDebugEval` could come through, refuses and names the method it would
have had to run. M2a answers a property named in an expression; M2b puts a row on every
object expansion, where `System.Exception`'s six computable properties agree with netcoredbg
while the five that would allocate or call native code are listed and refused. That is the
phase's whole argument in one object: netcoredbg fills the same rows by func-eval and its
own capture shows `_source`, `_data` and `_exceptionMethod` holding values the program never
computed. **M3 (method calls) is next**, and the decision to settle before binding anything
is the intrinsic story for `String.Concat` — a method whose whole job is to allocate cannot
be interpreted and must not be func-evaled.

**Phase 4 — Agent surface.** §5. In-process host, token-budgeted rendering,
trace-collect. Only meaningful after Phases 2–3; shipping it earlier means shipping
the same thing the five existing wrappers already ship. *(2026-10-24: a first cut,
experimental -- `Request::Snapshot`, `Request::Trace` and `hexdbg mcp`, §5 and
`hexdbg/DESIGN.md` §11, which lists the shapes and defaults the user is to confirm.)*

**Phase 5 — Symbols.** SourceLink → symbol server → search paths → decompilation
fallback. Turns "can't step into that" into "can."

**Phase 6 — Execution control.** Set next statement → restart frame → data breakpoints
→ thread freeze → disassembly / memory. *(2026-10-24: set next statement done, §4E; restart
frame done for the top frame, the same day. Also 2026-10-24, out of order: `readMemory` / `writeMemory` and
`memoryReference` done, §4E; and `disassemble`, instruction breakpoints and instruction
stepping, §4E/§4A.)*

**Phase 7 — Targets.** Pipe / SSH transport → multi-process → dump debugging (ClrMD
second backend) → optionally .NET Framework.

**Phase 8 — Distribution.** Open VSX extension (where Cursor, Windsurf, Kiro and
VSCodium install from), AUR / nixpkgs / Scoop, docs site. **launch.json
compatibility:** match `dotnet/vscode-csharp`'s schema closely enough that migration
is changing one `"type"` field. *(2026-09-24: not started, but the engine is already driven
by the real VS Code client in `vscode-smoke/`, an integration test with a throwaway
extension: 43 checks across two sessions pass on VS Code 1.138; 76 across four since
2026-09-28, adding function breakpoints, `setExpression`, two threads on one breakpoint, a
step over an `await`, restart and attach. The extension proper can
start from its debug-type contribution and adapter-descriptor factory.)* *(2026-10-25: **the extension, first cut**,
`vscode-extension/`: the `hexdbg` debug type with every setting the adapter reads in its
launch/attach schema (checked both ways against `crates/hexdbg/src/settings.rs` by
`test/schema.js`), the adapter found from `hexdbg.adapterPath`, the bundled build or `PATH`,
`${command:pickProcess}`, and F5 with no launch.json building the folder's project and debugging
the program MSBuild names. `npm run package` makes a one-platform `.vsix` (3.3 MB on linux-x64:
the stripped adapter, dbgshim with its MIT notice). Its VS Code test, 11 checks, stops at a
breakpoint through F5 with both the release build and the bundled one. Not published: the
publisher namespace, the per-platform builds and the licence file are the user's.)* *(Also 2026-10-25: `tools/package_release.py`
makes the adapter's own archive for clients other than VS Code -- `hexdbg-<version>-<rid>.tar.gz`
(3.5 MB on linux-x64): the stripped adapter, dbgshim beside it, `CONFIGURATION.md`, a notice.
`--check` unpacks it and launches `corpus/Basics` to its entry with `HOME` and `NUGET_PACKAGES`
pointed at an empty folder and `HEXDBG_DBGSHIM` unset; with the archive's dbgshim removed the
same check fails with the adapter's "dbgshim not found".)*

Rationale for the order: Phases 1–2 are what a user notices in the first ten minutes.
Phase 3 is what actually closes the gap with vsdbg. Phase 4 is the differentiator, and
it is worthless before Phase 2 — an agent reading a raw generic type name instead of a
collection summary is an agent reasoning over garbage.

---

## 8. Standing rules

1. **No feature without a test that fails before and passes after.** Non-negotiable;
   it is the entire safety mechanism for the working method (§6).
2. **Every value-producing change runs through the differential harness** before merge.
3. **Performance is measured, not asserted.** The profile is ICorDebug round-trips,
   PDB parse / line-mapping, and func-eval stalls — *not* SIMD. Optimize what the
   profiler shows. Benchmark only on a freshly rebooted machine (hibernation skews
   results badly on this hardware).
4. Green matrix on all four RIDs × three runtimes at the end of every phase.
5. **Attribution is mandatory.** Anything derived from netcoredbg (tests included) or
   ClrDebug keeps its MIT copyright and license text. `NOTICE` records what came from
   where. Be upfront about lineage in the README — accurate provenance is cheaper than
   an accusation of hiding it.
6. Do not copy, decompile, or bundle vsdbg. Ever.

---

## 9. Reference sources to keep checked out

```
refs/
├── runtime/          dotnet/runtime @ release/10.0   (sparse checkout)
│   ├── src/coreclr/inc/cordebug.idl        ← the ICorDebug contract, source of truth
│   ├── src/coreclr/inc/cordebuginfo.h, corhdr.h
│   ├── src/coreclr/debug/di/               ← right-side (mscordbi): real API behavior
│   ├── src/coreclr/debug/ee/               ← left-side, in-process debugger services
│   ├── src/coreclr/debug/daccess/          ← DAC
│   └── docs/design/coreclr/botr/           ← Book of the Runtime
├── diagnostics/      dotnet/diagnostics      dbgshim, SOS, dotnet-dump patterns
├── netcoredbg/       Samsung/netcoredbg      oracle + test corpus (D2)
├── sharpdbg/         MattParkerDev/sharpdbg  second oracle; study IlInterpreter
├── ClrDebug/         lordmilko/ClrDebug      ICorDebug binding reference
├── clrmd/            microsoft/clrmd         dump-debugging backend (Phase 7)
├── roslyn/           dotnet/roslyn           src/ExpressionEvaluator/ (Phase 3)
├── symstore/         dotnet/symstore         symbol server client (Phase 5)
├── ILSpy/            icsharpcode/ILSpy       decompiler fallback (Phase 5)
├── vscode-csharp/    dotnet/vscode-csharp    launch.json schema to stay compatible with
└── dap/              microsoft/debug-adapter-protocol   spec
```

`dotnet/runtime` is huge — `git clone --filter=blob:none --sparse` then
`git sparse-checkout set src/coreclr/debug src/coreclr/inc docs/design/coreclr`.

`cordebug.idl` and `src/coreclr/debug/di/` are the two most important entries in this
list. The IDL is the contract; `di/` is what the API *actually does*, which is
repeatedly not the same thing.

---

## 10. Language decision — spike S0

> **Outcome: Rust.** The decision and the case for it are recorded permanently in
> `WHY-RUST.md`; the measurements are in `spike-s0/RESULTS.md`. This section is kept as
> the process that produced it — the candidates, the pre-registered thresholds, the scope
> and the validity conditions — because the thresholds were written before the numbers
> existed and that is what makes the result worth anything.

The one decision not yet made. It gates Phase 1; Phase 0's harness (§6) is
language-agnostic and can start immediately either way.

### 10.1 Candidates

**Shortlist: Rust, or C# on ClrDebug with NativeAOT. Go is ruled out.**

- **Go — ruled out.** A debugger is FFI-saturated: hundreds of thousands of small
  calls into COM vtables, because the work happens in the debuggee and in `mscordbi`,
  not in our process. That is precisely the pattern **cgo** is worst at — tens of
  nanoseconds per call against ~1 ns for a direct call, plus it blocks the calling
  goroutine's OS thread and forces scheduler handoffs. Go also has no COM support
  (hand-rolled vtable dispatch through `unsafe`) and its cgo pointer rules are hostile
  to holding native handles and receiving callbacks on `mscordbi`'s own threads. Go's
  real strengths — goroutines, fast builds, trivial deploy — do not touch our
  bottleneck.
- **C# / .NET 10 on ClrDebug + NativeAOT.** ClrDebug (MIT) already binds the several
  hundred ICorDebug/IMetaData/ISym interfaces cross-platform, and it invokes vtable
  slots directly via `calli` rather than built-in COM interop — which is what makes it
  NativeAOT-compatible. (Carve-out: the `ClrDebug.DbgEng` namespace is *not*
  AOT-compatible due to DbgEng's non-conformant COM. We do not need DbgEng.) Using a
  library is not a project affiliation. Consequence to accept knowingly: same stack as
  sharpdbg, so differentiation must come from §5 architecture, not the language.
- **Rust.** Zero-cost FFI — the one language-level property that matters for this
  profile. `cordebug.idl` is machine-readable, so binding generation is unusually
  model-tractable, which is the factor that normally kills this option for a human
  team. **The strongest argument for it is not speed or memory:** ICorDebug objects are
  invalidated the moment the debuggee resumes — every `ICorDebugValue`, `Frame`, and
  `Chain` held across a `Continue()` becomes garbage. Use-after-continue is a whole
  bug class and the classic way debugger engines report nonsense values. Rust can tie
  handle lifetimes to a "stopped" token and turn that class into compile errors.
  Nothing in C# or C++ stops you. This is exactly the failure mode a model-written
  engine is most likely to produce.
- **C++** — only worth it to reuse netcoredbg's engine, which D2 already declined.

### 10.2 The TypeScript-to-Go analogy does not transfer

Worth recording, because it will come up again. The TS team's stated reasons were
port fidelity (line-by-line from an existing TypeScript codebase), a huge **mutable
cyclic** AST↔symbol↔type graph that "clashes fundamentally" with Rust's ownership
model, and native-first output. **Memory consumption was not among them.**

Both decisive factors are inert here: we are writing fresh, not porting, and a
debugger has no large cyclic in-process graph — it holds one stack, a few hundred
variables, and cached metadata. Resident memory is dominated by loaded PDBs and
metadata, not runtime overhead. The thing that disqualified Rust for TypeScript is
absent here; the thing that qualified Go for TypeScript is also absent.

### 10.3 The measurement

Decide on numbers, not argument. Build both arms; measure the FFI-saturated operation.

**Workload:** attach to a running debuggee, break, and **expand a 500-node object
graph** (nested objects, arrays, generic collections, strings — roughly what a watch
window materializes on a real frame). Report **wall-clock to full expansion** and
**peak RSS** of the debugger process. 20 runs, report median and p95.

**Pass/fail:**

| Result | Decision |
|---|---|
| C#-AOT within **20%** of Rust | **Take C#.** Keep the quarter. Perf difference is inside the noise of what ICorDebug IPC costs anyway. |
| C#-AOT **20–100%** slower | Judgement call. Weigh against the ~2–3 month delay to first breakpoint. Default still C#. |
| C#-AOT **≥2×** slower | **Rust is justified on evidence.** Also investigate *why* before committing — it may be a fixable marshalling mistake in our arm rather than a language property. |

### 10.4 Scope — what to deliberately cheat on

The measurement is object-graph expansion. Everything not on that path is out of scope
for S0:

- **No source-line breakpoints.** Skip PDB line mapping entirely — break by *method*
  via `IMetaDataImport::EnumMethods` → `ICorDebugFunction::CreateBreakpoint()` at IL
  offset 0. This removes the single largest chunk of work from both arms and does not
  touch what is being measured.
- No DAP layer, no CLI, no expression evaluation, no stepping beyond the one break.
- Launch-and-attach only; no attach-by-name, no multi-process.

What each arm *must* genuinely implement, because it is on the measured path and is
where the languages actually differ: **`ICorDebugManagedCallback` as a real callback
object that `mscordbi` invokes.** In Rust this means producing a vtable the runtime
calls into — `windows-rs` `#[implement]` on Windows, hand-built vtables elsewhere.
This is the highest-risk part of the Rust arm; if S0 fails, it fails here.

### 10.5 Sequencing and estimate

**Build the C# arm first.** It yields three things the Rust arm reuses: the debuggee
test program, the measurement harness, and — most valuable — a known-good trace of
*which ICorDebug calls in which order* produce a correct expansion. The Rust arm then
ports a working call sequence instead of exploring blind.

| Step | Estimate |
|---|---|
| Debuggee + harness + C# arm | 2–3 days |
| Rust arm (bindings + callback vtable + port) | 5–8 days |
| Measurement, Linux smoke test, writeup | 1 day |
| **Total** | **~1.5–2 weeks** |

### 10.6 Validity conditions

1. **Measure only on a freshly rebooted machine** (rule §8.3). A 20% threshold decides
   a quarter of work; hibernation-degraded timings on this hardware are large enough
   to invert the result. Verify boot state before the run, do not assume it.
2. **Smoke-test the Rust arm on Linux before deciding.** Windows flatters it —
   `windows-rs` provides real COM support there. On Linux and macOS,
   `mscordbi.so`/`.dylib` exposes a COM-like ABI with no OS COM runtime, so the
   callback vtable is hand-rolled. Deciding on Windows numbers alone hides that cost.
3. Both arms must produce **identical expansion output**, diffed. An arm that is fast
   because it silently skipped nodes is not a result.

### 10.7 Progress

**Both arms built and measured cold, 2026-08-30.** Full table, method and caveats:
`spike-s0/RESULTS.md`. `tools/bench_ready.py` printed CLEAN (cold boot, no sleep cycles)
before every run, per §10.6.1.

All configurations produced the identical graph and the identical checksum
`0x75D522212143DBAA` — 7,669 values / 512 objects / 4,091 fields / 3,577 elements /
2,045 strings, 0 failures — so §10.6.3 is satisfied and no arm is fast by skipping work.

| Arm | median | peak RSS |
|---|---:|---:|
| C# NativeAOT (the candidate named in §10.1) | 1095.8 ms | 54.3 MB |
| C# Release JIT | 252.2 ms | 65.4 MB |
| Rust release | 35.0 ms | 20.1 MB |

**C#-AOT is 25–31× slower than Rust; the best C# configuration is ~6× slower**, at
2.6–3.3× the resident memory. Against §10.3's table this is the `≥2×` row:
**Rust is justified on evidence.** The margin is an order of magnitude outside the ±20%
band that would have kept C#, so it does not turn on measurement precision.

§10.3 also asks *why*, before committing. Two answers, and both correct assumptions made
earlier in this section:

1. **NativeAOT is 4.3× slower than JIT here, not faster.** Not a PGO effect — disabling
   `TieredPGO` costs the JIT build only ~25%. Leading hypothesis, *not proven*: ClrDebug
   0.4.2 emits IL at runtime for vtable dispatch (`DynamicMethod` ×17 in `ClrDebug.dll`),
   which NativeAOT cannot do, so a fallback path runs instead. §10.1 reasoned that
   ClrDebug's `calli` dispatch "is what makes it NativeAOT-compatible" — that is true and
   it does run correctly under AOT, but AOT-compatible turned out not to mean AOT-fast.
   Confirming the cause means decompiling ClrDebug's dispatch path.
2. **The workload is not IPC-bound, which §10.7 previously asserted it was.** The walker
   is a literal port, so every arm hits the same call sites in the same order against the
   same mscordbi; anything ClrDebug adds underneath moves the C# figure up, not down. The
   shared cross-process cost is therefore bounded above by the fastest arm: **≤4.6 µs per
   visit**, not the ~34.5 µs previously attributed to "essentially all ICorDebug
   round-trip". At least ~86% of the C# JIT arm's time was client-side binding overhead.
   This removes the argument that language choice cannot matter on this profile — on this
   workload it dominates.

The Rust arm was a port, not an exploration, and it behaved like one: written against
`spike-s0/RUST-ARM.md` and correct on its first run, in one session against a 5–8 day
estimate. The highest-risk item §10.4 identified — `ICorDebugManagedCallback` as a real
callback object mscordbi invokes — worked first time as four hand-built vtables.

**§10.6.2, the Linux smoke test: PASSED** (`spike-s0/Dockerfile.linux-smoke`, .NET 10 on
Debian x86-64) — first run, no fixes: median 25.6 ms, peak RSS 13.6 MB, identical
checksum and counts. The condition existed because Windows flatters a Rust debugger,
`windows-rs` supplying `#[implement]` where Linux has no COM runtime at all. **The port
uses no `windows-rs`**, so the callback vtables were already hand-built and Linux ran the
same files; only `proc.rs` differs, and none of it is on the measured path. Treat this as
a portability result, not a cross-platform benchmark: the container is on the same host
under WSL2, and the C# arm was not built for Linux (`.csproj` pins `win-x64`), so the
C#-vs-Rust ratio stays a Windows-only claim.

**All validity conditions in §10.6 are now met, and the decision is recorded in
`WHY-RUST.md`.**

### 10.8 Prerequisites — verified present 2026-08-30

`dotnet` SDK 10.0.101 (runtimes 8.0.30 / 9.0.19 / 10.0.1 — the CI matrix, locally);
`rustc` / `cargo` 1.92.0, target `x86_64-pc-windows-msvc`.
Add `x86_64-unknown-linux-gnu` and `aarch64-apple-darwin` targets before 10.6.2 — still
outstanding. The NativeAOT arm additionally needs the MSVC linker: `tools/aot_publish.bat`
runs the publish under VsDevCmd because ILC cannot find `vswhere.exe` on this machine.
`mscordbi` and `dbgshim` ship with the installed runtimes. **Nothing to install.**

**An M4 Pro MacBook Pro was used on 2026-08-31, and both questions it was needed for are
answered — see §6.9.** The **AArch64 ABI** of the hand-built COM vtables is correct
(`extern "system"` is AAPCS64 there, and the managed-callback vtables mscordbi calls into
are where a mismatch would have landed): same checksum as Windows and Linux. **§6.5's
macOS entitlements gate does not exist** for managed debugging. `osx-arm64` is validated
and `linux-arm64` is most of the way there by proxy. `proc.rs` gained its Darwin
implementation for this, and the run found two bugs in it that no other platform could
reach. M4 timings are a fresh baseline, never a comparison against the Windows numbers.
