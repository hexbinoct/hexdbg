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
src/harness-rust/     (not started)
```

Run: `dotnet run --project src/Harness.CSharp -- <Debuggee.exe> <depth> <iterations> <attachDelayMs>`

## Status — 2026-08-30 — C# arm WORKING, first numbers in

```
median         : 264.4 ms      p95 : 320.0 ms      min/max : 257.3 / 320.0 ms
peak RSS       : 66.1 MB
graph          : values=7669 objects=512 fields=4091 elements=3577 strings=2045
                 nulls=512 capped=0 failures=0
checksum       : 0x75D522212143DBAA — identical across all 25 hits
```

20 measured samples, 5 warmup discarded, depth 9 (511 `Node` + 1 `Workspace` = 512
objects; 512 nulls = the 256 leaves' two null children). Zero failed reads, stable
checksum: the walk is complete and deterministic, so this is a valid measurement of the
intended operation.

**~34.5 us per value visit.** 7,669 visits in 264 ms, and essentially all of it is
ICorDebug round-trip cost. That is direct evidence for the premise the whole language
argument rests on (ROADMAP §10.2): this workload is IPC-bound, not allocation-bound.

**These numbers are provisional.** The machine is in hibernation-degraded state
(`tools/bench_ready.py` says DIRTY: last startup was a resume from hibernation, 5 resumes
since). Per ROADMAP §10.6.1 the deciding run must happen after a cold boot.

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

1. Cold-boot the machine, re-run, record the deciding C# number.
2. Build the Rust arm against this now-known-good ICorDebug call sequence.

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
