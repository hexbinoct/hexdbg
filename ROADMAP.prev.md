# Open .NET Debugger — Fork Plan & Gap Analysis

Baseline: `Samsung/netcoredbg` @ HEAD (3.2.0-1092 line), MIT.
All "current state" claims below were read out of the source tree, not assumed.

---

## 0. Baseline facts (verified)

| Thing | Value |
|---|---|
| Size | ~44k LOC C++ (`src/`), ~2.8k LOC C# (`src/managed`, netstandard2.0) |
| Pinned runtime | `CORECLR_BRANCH = release/10.0`, `DOTNET_CHANNEL = 10.0` |
| Protocols | DAP, GDB/MI, CLI (`src/protocols/`) |
| DAP commands implemented | **23** |
| Public CI | **None.** `.github/` contains only `pull_request_template.md` |
| Test suite | 95 dirs, overwhelmingly MI-driven (`MITest*`), 2 CLI tests, no DAP suite |
| Wiki "Features" page | Last edited **Nov 2018** — do not trust it |

**Implemented DAP commands:**
`initialize, launch, attach, configurationDone, disconnect, terminate, threads,
stackTrace, scopes, variables, evaluate, setExpression, setVariable, continue,
pause, next, stepIn, stepOut, setBreakpoints, setFunctionBreakpoints,
setExceptionBreakpoints, exceptionInfo` (+ `cancel`)

**Advertised capabilities (all of them):**
`supportsConfigurationDoneRequest, supportsFunctionBreakpoints,
supportsConditionalBreakpoints, supportTerminateDebuggee, supportsSetVariable,
supportsSetExpression, supportsTerminateRequest, supportsCancelRequest,
supportsExceptionInfoRequest, supportsExceptionFilterOptions`
— plus `supportsExceptionOptions = false // TODO add implementation` (their comment).

**What already works and is genuinely good** — do not casually touch these:
- Hot reload (`ICorDebugModule2::ApplyChanges`, `breakpoint_hotreload.cpp`, 9 hot-reload tests)
- Async stepping (`stepper_async.cpp`, `metadata/async_info.cpp`)
- Just-My-Code (`metadata/jmc.cpp`, `SetJMCStatus`, honors `DebuggerHidden`/`DebuggerStepThrough`)
- Interop / mixed native+managed on Linux (ptrace-based, incl. arm32 and riscv64 single-step helpers)
- Portable PDB + embedded PDB reading (`SymbolReader.cs`, System.Reflection.Metadata)

These three subsystems (hot reload, interop, async stepper) are the most
concurrency-fragile code in the repo. Early phases must not modify them.

---

## 1. Fork decision — the honest version

The case for forking is stronger than usual here: no public CI, a stale
feature wiki, and releases arriving roughly twice a year. You will not get
fast review.

Three things to hold onto anyway:

1. **License hygiene is mandatory, not optional.** MIT requires preserving the
   Samsung copyright and license text. Keep `LICENSE` and `AUTHORS` intact, add
   a `NOTICE` stating the fork point commit SHA and that this is a derivative
   work. Rename the binary and the DAP `type` string so nobody confuses the two.
2. **Keep rebasing cheap.** Upstream still ships real fixes (3.2.0 added nullable
   inspection and interop native breakpoints). Structure new work as new files
   and thin call-sites rather than rewrites of existing files, so
   `git rebase upstream/master` stays survivable for at least the first year.
3. **The bottleneck isn't reviewers, it's silence.** A debugger that reports a
   wrong variable value doesn't crash — it lies, and the user debugs the wrong
   thing for an hour. Volume of changes is not the risk; *unverified* changes
   are. That's why Phase 0 is CI and not a feature. The rule for this project:
   **no feature merges without a test that fails before it and passes after.**

---

## 2. The gap, by subsystem

### A. Protocol surface (cheap, immediately visible)

| Gap | DAP surface | Notes |
|---|---|---|
| Logpoints | `logMessage` on `SourceBreakpoint` | **Absent.** No `logMessage` parsing anywhere. High value, low cost. |
| Hit-count breakpoints | `hitCondition` | **Absent** — string not present in the tree. |
| Exception options | `supportsExceptionOptions` | Their own TODO. Per-type break-on-throw. |
| Source request | `source` | Serve embedded PDB source / decompiled source |
| Module list | `modules`, `loadedSources` | Needed for "symbols loaded?" UX |
| Breakpoint resolution | `breakpointLocations` | Stops silently-misplaced breakpoints |
| Autocomplete | `completions` | Watch window + REPL |
| Step-in targets | `stepInTargets` | Choosing which call on `a(b(c()))` |
| Stepping granularity | `statement`/`line`/`instruction` | Pairs with disassembly |
| Restart | `restart`, `restartFrame` | |
| Hover eval | `supportsEvaluateForHovers` | |
| Value formatting | `supportsValueFormattingOptions` | hex/dec toggle |
| Paged stacks | `supportsDelayedStackTraceLoading` | Perf on deep/async stacks |
| Clipboard context | `supportsClipboardContext` | Copy-value without truncation |

### B. Expression evaluator — the single biggest quality gap

Current architecture (`src/managed/StackMachine.cs` → `src/debugger/evalstackmachine.cpp`):
Roslyn is used **only as a parser**. `CSharpSyntaxTree.ParseText` produces a tree,
a hand-written walker maps raw `SyntaxKind`s into a C++ stack machine.
There is **no `SemanticModel`, no binder, no overload resolution, no type inference.**

~78 `SyntaxKind`s are handled. Verified **not** handled:

- lambdas (`SimpleLambdaExpression`, `ParenthesizedLambdaExpression`)
- LINQ — both query syntax (`QueryExpression`) and any method chain needing a lambda
- string interpolation (`InterpolatedStringExpression`)
- tuples (`TupleExpression`), deconstruction
- ranges and indices (`RangeExpression`, `IndexExpression`) — `a[1..3]`, `^1`
- pattern matching, `switch` expressions (`IsPatternExpression`, `SwitchExpression`)
- anonymous types, `with` expressions
- array creation (`ArrayCreationExpression`, `ImplicitArrayCreationExpression`)
- collection expressions `[1, 2, 3]`
- `await`, `default(T)`, `nameof`, null-forgiving `!`, `stackalloc`, `throw` expressions

Two paths:

- **B1 — incremental.** Keep the stack machine, add `SyntaxKind`s one at a time.
  Cheap per feature, but lambdas/LINQ are effectively unreachable this way,
  because they need a binder and IL emission, not tree-walking.
- **B2 — compile and func-eval (recommended, own phase).** Build a real
  `CSharpCompilation` over the frame's scope, bind, emit IL for the expression
  into a synthetic method, `ICorDebugEval2::CallParameterizedFunction` it.
  This is exactly what Visual Studio does.

  **The lever:** Roslyn's expression compiler is MIT and in-repo at
  `dotnet/roslyn/src/ExpressionEvaluator/`. Confirmed live at
  `CSharp/Source/ExpressionCompiler/CSharpExpressionCompiler.cs`.
  Caveat to check early: the outer shell binds to VS's Concord API
  (`Microsoft.VisualStudio.Debugger.Clr` / `.Evaluation`), which is a closed
  reference assembly. The portable, Dkm-free core lives under
  `src/ExpressionEvaluator/Core/Source/ExpressionCompiler` — that's the piece to
  adapt. **Spike this before committing to B2.**

  Ship behind a flag, keep the stack machine as fallback for at least two releases.

### C. Value presentation

- **`DebuggerDisplay`** — absent. This is the difference between a watch window
  showing `Count = 3` and showing `System.Collections.Generic.List\`1[System.String]`.
  Highest visible-quality-per-line-of-code item in the whole plan.
- **`DebuggerTypeProxy`** — absent. Required for sane `Dictionary<,>`, `Lazy<T>`,
  `Task<T>`, `ImmutableArray<T>` display.
- **`DebuggerBrowsable`** — only partially handled in `evaluator.cpp`; needs full
  `Never` / `Collapsed` / `RootHidden`.
- Collection & dictionary summaries, lazy/paged child enumeration for large sets
- "Raw View", static members node, non-public members node
- Hex/decimal formatting
- **Return value on step-out** — `ICorDebugILFrame3::GetReturnValueForILOffset`
  is not referenced anywhere. Add `$returnValue`.
- `$exception` pseudo-variable

### D. Symbols

- **SourceLink — absent.** No `SourceLink` string in the tree. Means no stepping
  into BCL or NuGet package source. Table stakes for a modern debugger.
- **Symbol servers — absent.** No symstore/MSDL client. Port from `dotnet/symstore`.
- No symbol search paths / `SymbolOptions`; PDB must sit beside the DLL
- No decompilation fallback for frames without PDBs (ILSpy's
  `ICSharpCode.Decompiler` is MIT and does this)
- No Windows (full) PDB support — matters only if .NET Framework lands (F)

### E. Execution control

- **Set next statement — absent.** No `SetIP` / `CanSetIP` anywhere.
  Maps to DAP `goto` / `gotoTargets`. Frequently the #1 requested debugger feature.
- Data breakpoints (`dataBreakpointInfo` / `setDataBreakpoints`)
- Instruction breakpoints, `disassemble`, `readMemory` / `writeMemory`
- Thread freeze/thaw; thread names (`threads` currently emits id+name only,
  `running` is commented out)
- Parallel stacks / full async causality chains beyond the current stepper
- Multi-process: `dotnet run` launching a child, attach-by-name, auto-attach to children

### F. Targets & transports

- **Dump / post-mortem debugging** — absent (`minidump` not in tree). Note this is
  a *different engine*: ICorDebug is live-process; dumps go through ClrMD
  (`microsoft/clrmd`, MIT). Plan it as a second backend behind the same DAP front-end.
- **.NET Framework / desktop CLR** — CoreCLR only today. Would need `mscordbi` +
  full-PDB reading. Big; decide whether it's in scope at all.
- **Remote transports** — no `pipeTransport`. vsdbg's SSH/docker story is a real
  reason people stay on it.
- Startup-suspend / wait-for-debugger (`DOTNET_DefaultDiagnosticPortSuspend`)
- Out of scope initially, name explicitly so nobody wanders in: Mono/Unity
  (different wire protocol), Blazor WASM (different protocol again)

### G. Engineering infrastructure — **Phase 0, non-negotiable**

- GitHub Actions matrix: linux-x64, linux-arm64, win-x64, osx-arm64 × .NET 8/9/10
- Port the 95-dir test suite into something CI actually runs on every PR
- **Build a DAP conformance suite.** Today's tests are MI-driven, but DAP is
  the product surface. This is the largest single Phase 0 task.
- Sanitizer builds: ASan, TSan, UBSan. Non-optional for threaded C++ that also
  drives `ptrace`.
- Fuzz the DAP JSON front-end (`vscodeprotocol.cpp` parses untrusted-ish input)
- Flake quarantine + deterministic timing harness — debugger tests are racy by nature
- Release automation, reproducible builds, signed binaries
- Packaging: VS Code extension published to **Open VSX** (that's where Cursor,
  Antigravity, Kiro, Windsurf, VSCodium install from), plus AUR/nixpkgs/Scoop
- **launch.json compatibility:** match `dotnet/vscode-csharp`'s config schema as
  closely as possible so migration is changing one `"type"` field.

---

## 3. Reference sources to keep checked out

```
refs/
├── runtime/          dotnet/runtime @ release/10.0   (sparse checkout)
│   ├── src/coreclr/inc/cordebug.idl        ← the ICorDebug contract, source of truth
│   ├── src/coreclr/inc/cordebuginfo.h, corhdr.h
│   ├── src/coreclr/debug/di/               ← right-side (mscordbi): real API behavior
│   ├── src/coreclr/debug/ee/               ← left-side, in-process debugger services
│   ├── src/coreclr/debug/daccess/          ← DAC
│   └── docs/design/coreclr/botr/           ← Book of the Runtime
├── diagnostics/      dotnet/diagnostics    dbgshim, SOS, dotnet-dump patterns
├── clrmd/            microsoft/clrmd       dump-debugging backend (Phase 6)
├── roslyn/           dotnet/roslyn         src/ExpressionEvaluator/ (Phase 4)
├── symstore/         dotnet/symstore       symbol server client (Phase 3)
├── ILSpy/            icsharpcode/ILSpy     decompiler fallback (Phase 3)
├── vscode-csharp/    dotnet/vscode-csharp  launch.json schema to stay compatible with
├── dap/              microsoft/debug-adapter-protocol   spec
└── upstream/         Samsung/netcoredbg    track for rebases
```

`dotnet/runtime` is huge — use `git clone --filter=blob:none --sparse` and
`git sparse-checkout set src/coreclr/debug src/coreclr/inc docs/design/coreclr`.

Note: netcoredbg's own build already fetches `dotnet/runtime` shallowly into
`.coreclr/` via `fetchdeps.cmake`. Point `CORECLR_DIR` at the shared checkout
instead of letting each build re-clone.

---

## 4. Sequencing

Each phase = many features, but **one feature at a time**, each with tests.

**Phase 0 — Foundation.** Fork hygiene, rename, CI matrix, DAP conformance
harness, sanitizers, release automation. No user-visible features. Do not skip.

**Phase 1 — Protocol surface.** Section A, cheapest first: logpoints →
hitCondition → breakpointLocations → modules/loadedSources → source →
exceptionOptions → completions → stepInTargets. Each is small and independently
shippable; good for calibrating the workflow before anything hard.

**Phase 2 — Value presentation.** Section C. `DebuggerDisplay` first —
best visible-quality return in the project. Then `DebuggerTypeProxy`, collection
views, hex format, `$exception`, `$returnValue`.

**Phase 3 — Symbols.** SourceLink → symbol server → search paths →
decompilation fallback. Turns "can't step into that" into "can".

**Phase 4 — Expression evaluator.** The B2 rebuild. Longest and riskiest phase.
Start with a 1–2 week spike on whether Roslyn's EE core can be lifted free of
the Concord/Dkm reference assemblies. Flag-gated, fallback retained.

**Phase 5 — Execution control.** Set next statement → restart frame →
data breakpoints → thread freeze → disassembly/memory.

**Phase 6 — Targets.** Pipe/SSH transport → multi-process → dump debugging
(ClrMD second backend) → optionally .NET Framework.

**Phase 7 — Distribution.** Open VSX extension, distro packages, docs site.

Rationale for the order: Phases 1–3 are what a user notices in the first ten
minutes and are individually small. Phase 4 is the thing that actually closes
the gap with vsdbg, but it's also where a project like this dies if the test
infrastructure isn't already solid — hence it comes fourth, not first.

---

## 5. Standing rules

1. No feature without a test that fails before and passes after.
2. New code in new files where possible; keep rebases onto upstream cheap.
3. Don't touch hot reload, interop, or the async stepper before Phase 4.
4. Every phase ends with a green matrix on all four platforms × three runtimes.
5. Preserve upstream copyright and attribution in every file you inherit.
