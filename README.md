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

## Status — 2026-08-30 — BLOCKED, no numbers yet

**Working:** debuggee builds and produces the graph; `dbgshim` loads; `CreateVersionStringFromModule`
and `CreateDebuggingInterfaceFromVersion` both succeed; `Initialize` / `SetManagedHandler` /
`DebugActiveProcess` all return success; the managed callback is wired and events are
delivered. `Walker` compiles.

**Blocked:** **the debuggee dies immediately after attach.** Every configuration that
delivers events shows exactly `CreateProcess` then `ExitProcess`, with the debuggee
terminating before it reaches `Main` (launch path) or before its next statement (attach
path). No `LoadModule` ever arrives, so the breakpoint is never armed.

### Hypotheses eliminated

| # | Hypothesis | Test | Result |
|---|---|---|---|
| 1 | Wrong call order | Compared against netcoredbg `ManagedDebugger::Startup`: `QueryInterface → Initialize → SetManagedHandler → DebugActiveProcess`, with `ResumeProcess` before the callback | Our order already matched. No change. |
| 2 | COM wrappers being GC'd | Rooted `CorDebug` / `CorDebugProcess` / callback in statics | Real bug, fixed — but not this one |
| 3 | dbgshim 9.0 vs runtime 10.0 mismatch (no 10.x package exists) | Ran the same attach against a net9.0 debuggee | Dies identically. Not version-related. |
| 4 | Missing `ICorDebugManagedCallback2` (CoreCLR kills the debuggee if the handler lacks it) | Reflected over `CorDebugManagedCallback` | Implements `ICorDebugManagedCallback` 1, 2, 3 and 4. Not it. |
| 5 | The dbgshim launch handshake | Switched to plain attach-to-running-process (`Process.Start` + poll for `coreclr.dll` + `DebugActiveProcess`) | Identical failure. Not launch-related. |

### Next steps, in order

1. **Control experiment first.** Install `netcoredbg` and attach it to this same debuggee on
   this machine. If netcoredbg also fails, the cause is environmental (security software
   blocking debugger attach, policy, etc.) and not our code. This is cheap, it is a genuine
   experiment rather than another guess, and netcoredbg is wanted as a differential oracle
   anyway (ROADMAP §6.1) — so the work is not wasted either way.
2. **Interrogate the Continue path.** Prime remaining suspect: how ClrDebug applies
   `CorDebugManagedCallbackEventArgs.Continue`. ICorDebug's stop-go model is strict about
   who calls `Continue`, on which controller, and from which thread; netcoredbg queues
   continues rather than calling them inline from the callback. Read ClrDebug's callback
   implementation, then try driving `Continue` manually off the callback thread.
3. **Find a known-good ClrDebug attach sample** in the upstream repo and diff it against
   `Program.cs`. Not located yet.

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
