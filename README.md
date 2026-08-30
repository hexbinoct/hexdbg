# spike-s0 — language decision

Measures the FFI-saturated operation (object-graph expansion at a breakpoint) in C# and
in Rust, to decide the engine language on numbers rather than argument.
Spec, pass/fail criteria and scope: `../ROADMAP.md` §10.

```
src/Debuggee/        test program: complete binary tree, 2^depth - 1 Node objects (depth 9 => 511)
                     multi-targets net10.0;net9.0 so the runtime can be varied
src/Harness.CSharp/  C# arm: dbgshim + ClrDebug + ICorDebug value walk
  Program.cs           start, attach, arm breakpoint, measure
  Walker.cs            the measured operation — expansion with checksum + failure counting
src/harness-rust/    Rust arm: same sequence, hand-rolled COM, no windows-rs
  com.rs               ComPtr, Interface trait, HRESULT checking
  cordebug.rs          interface vtables, slot order generated from cordebug.idl / cor.h
  callback.rs          the four ICorDebugManagedCallback vtables, hand-built
  walker.rs            the measured operation — a literal port of Walker.cs
  shim.rs proc.rs      dbgshim loading; module list + peak RSS (the only platform-specific file)
Dockerfile.linux-smoke  the ROADMAP 10.6.2 Linux validation run
```

Run either arm with an **absolute** debuggee path (both resolve it against their own
working directory, not the repo root):

```
dotnet run --project src/Harness.CSharp -- <Debuggee.exe> <depth> <iterations> <attachDelayMs>
src/harness-rust/target/release/harness-rust.exe <Debuggee.exe> <depth> <iterations> <attachDelayMs>
```

## Status — 2026-08-30 — BOTH ARMS BUILT AND MEASURED COLD

Full table and analysis: **`RESULTS.md`**. Headline, cold-booted machine, all arms
producing the identical graph and the identical checksum `0x75D522212143DBAA`:

| Arm | median | peak RSS |
|---|---:|---:|
| C# NativeAOT (the candidate ROADMAP §10.1 names) | 1095.8 ms | 54.3 MB |
| C# Release JIT | 252.2 ms | 65.4 MB |
| Rust release | 35.0 ms | 20.1 MB |

**Rust is 25–31× faster than C#-AOT and ~6× faster than the best C# configuration**, at
~1/3 the resident memory. ROADMAP §10.3's `≥2×` row: *"Rust is justified on evidence."*

Two things that came out of the measurement and were not expected:

1. **NativeAOT is 4.3× slower than JIT**, not faster — and dynamic PGO explains only ~25%
   of the JIT's advantage. Leading (unproven) cause: ClrDebug emits IL at runtime for
   vtable dispatch, which NativeAOT cannot do. ClrDebug is AOT-*compatible*, not AOT-*fast*.
2. **The workload is not IPC-bound.** The earlier "~34.5 µs per visit, essentially all
   ICorDebug round-trip" reading was wrong: Rust does the same calls in ~4.6 µs per visit,
   so the shared cross-process cost is bounded by that and the rest was client-side
   binding overhead.

**Linux smoke test (ROADMAP §10.6.2): PASSED** — first run, no fixes. median 25.6 ms,
peak RSS 13.6 MB, identical checksum. The condition existed because `windows-rs` gives
Windows real COM support and Linux has none; this port never used `windows-rs`, so the
hand-built callback vtables were already the portable path and only `proc.rs` differed.
Treat it as portability evidence, not a cross-platform benchmark — same host under WSL2,
and the C# arm was never built for Linux.

**All §10.6 validity conditions are met. The decision is recorded in `../WHY-RUST.md`.**

### Root cause of the two-day-shaped bug

**ClrDebug's `CorDebugManagedCallbackEventArgs.Continue = true` calls `Continue()`
re-entrantly from inside the ICorDebug managed callback. ICorDebug's stop-go model does
not tolerate that: the runtime tears the debuggee down.** It presents as `CreateProcess`
followed immediately by `ExitProcess`, with the debuggee dying before `Main` — which
looks like an attach failure and is not one. netcoredbg never continues inline.

Fix: set `e.Continue = false`, push `e.Controller` onto a queue, and call
`Continue(false)` from a dedicated pump thread. Also dispatch every event from a single
`OnAnyEvent` handler rather than separate per-event subscriptions, so the work for an
event is guaranteed to complete before that event is continued.

### How it was found

Five hypotheses were eliminated by experiment before the control run settled it:

| # | Hypothesis | Test | Result |
|---|---|---|---|
| 1 | Wrong call order | Compared to netcoredbg `ManagedDebugger::Startup` | Already matched |
| 2 | COM wrappers GC'd | Rooted `CorDebug`/`CorDebugProcess`/callback in statics | Real bug, fixed — not the cause |
| 3 | dbgshim 9.0 vs runtime 10.0 (no 10.x package exists) | Attach against a net9.0 debuggee | Dies identically — not version-related |
| 4 | Missing `ICorDebugManagedCallback2` | Reflected over the type | Implements 1, 2, 3 and 4 — not it |
| 5 | dbgshim launch handshake | Switched to attach-to-running | Identical failure — not launch-related |

**The control experiment was what broke it open.** Downloading netcoredbg 3.2.0-1092 and
attaching it to the *same* debuggee on the *same* machine proved the environment was fine
and the bug was ours — and its log showed the `library loaded: Debuggee.dll` events we
were never receiving. Cost: about ten minutes. It replaced guessing with a partition of
the hypothesis space, and it also stood up the differential oracle ROADMAP §6.1 wants.

### Next

S0 is complete. See `../NEXT.md` — the project moves to Phase 0 (`../ROADMAP.md` §6).

## macOS / Apple silicon — prepared, not yet run

`./mac-smoke.sh` from inside this folder. Prepared 2026-08-30 for an M4 MacBook Pro.

**What it is for.** Every ICorDebug vtable, thunk and managed callback here has only ever
executed on x86-64. On AArch64 `extern "system"` is AAPCS64, and the four
`ICorDebugManagedCallback` vtables mscordbi calls *into* are exactly where an ABI mismatch
would surface. A matching checksum (`0x75D522212143DBAA`) settles that question. The run
also walks into ROADMAP §6.5, macOS signing / entitlements, which gates that platform — a
permission failure is a **result**, not a broken script.

**What was added for it:** a Darwin branch in `src/proc.rs` (no `/proc` on macOS, so
`lsof` locates the loaded `libcoreclr.dylib`, with an on-disk runtime scan as fallback, and
`getrusage(ru_maxrss)` gives peak RSS — already bytes on macOS, unlike Linux); and
`shim.rs` now derives the .NET RID from the host, so it finds the `osx-arm64` dbgshim. None
of it is on the measured path. The rest of the arm is unchanged and shared across all three
platforms.

**Getting the code there:** this repo has **no remote**, so `git clone` is not available —
copy the `spike-s0/` folder across, or add a remote first. The script needs no git.
Prerequisites on the Mac: .NET 10 SDK (arm64) and a Rust toolchain; the script checks for
both and stops with install instructions rather than failing halfway. It downloads only
`libdbgshim.dylib` and writes everything under `src/harness-rust/target/`.

Timings from that machine are a fresh baseline for it alone — never a comparison against
the Windows numbers (different OS, ISA and memory system, and see `RESULTS.md` on the ratio
not being condition-invariant).

## Findings worth keeping

1. **`dbgshim` stopped shipping in the shared runtime after .NET 6.** On this machine it
   exists for 2.1–6.0 only, not 8/9/10. It comes from the RID-specific NuGet package
   `Microsoft.Diagnostics.DbgShim.win-x64`, whose newest version is **9.0.661903 — there is
   no 10.x**. Anything documenting "find dbgshim next to coreclr" is stale. Affects the Rust
   arm identically.
2. **ClrDebug's COM wrappers must be rooted.** `CorDebug` / `CorDebugProcess` held only in a
   local get collected once the callback returns, the RCW releases, and the debugger
   silently detaches — presenting as "no events arrive", which looks nothing like a lifetime
   bug. This is exactly the use-after-invalidation class that ROADMAP §10.1 argues Rust
   could encode in the type system; here it cost four runs to find.
3. **ClrDebug does not auto-continue.** `CorDebugManagedCallbackEventArgs.Continue` defaults
   to false, so an unhandled event freezes the debuggee permanently.
4. **The ClrDebug API is not the risk.** ~300 lines of first-draft debugger code — launch,
   attach, metadata lookup, breakpoint, recursive value walk — produced exactly one compile
   error (an ambiguous `mdFieldDef` conversion). Typed event args, `Extensions.As<T>()`,
   `Extensions.EnumFields()`, `GetMetaDataInterface<T>()` all behave as documented. Time to
   a successful attach call was hours. That data point stands regardless of how the
   remaining bug resolves — the difficulty here is ICorDebug's protocol, not the language
   binding, which is precisely the variable S0 is trying to isolate.
