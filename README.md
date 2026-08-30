# spike-s0 — language decision

Measures the FFI-saturated operation (object-graph expansion at a breakpoint) in C# and
in Rust, to decide the engine language on numbers rather than argument.
Spec, pass/fail criteria and scope: `../ROADMAP.md` §10.

```
src/Debuggee/        test program: complete binary tree, 2^depth - 1 Node objects (depth 9 => 511)
src/Harness.CSharp/  C# arm: dbgshim + ClrDebug + ICorDebug value walk
  Program.cs           launch, attach, arm breakpoint, measure
  Walker.cs            the measured operation — expansion with checksum + failure counting
src/harness-rust/     (not started)
```

Run: `dotnet run --project src/Harness.CSharp -- <path-to-Debuggee.exe> <depth> <iterations>`

## Status — 2026-08-30

**Working:** debuggee builds and produces the graph; dbgshim loads; process launches
suspended; the runtime-startup callback fires and hands back a typed `CorDebug`; the
managed callback is wired and events are delivered (`CreateProcess`, `ExitProcess`
observed); `Walker` compiles.

**Blocked:** the attach handshake. The breakpoint is never armed because no `LoadModule`
event arrives. Tried:

| Sequence | Result |
|---|---|
| `Initialize` + `SetManagedHandler` | no events at all; debuggee runs free to completion |
| `Initialize` + `SetManagedHandler` + `DebugActiveProcess` | `CreateProcess` then immediate `ExitProcess` — debuggee dies before `Main` |
| `SetManagedHandler` + `DebugActiveProcess`, no `Initialize` | `E_FAIL` delivered into the startup callback |

The third result also suggests a race: `ResumeProcess` is called on the main thread right
after `RegisterForRuntimeStartup`, so the runtime may get going before registration
completes.

**Next:** stop guessing and read a known-good sequence — netcoredbg's dbgshim usage
(`ManagedDebugger` startup path), ClrDebug's own samples, or `dotnet/diagnostics`.
Settle the ordering, including whether `ResumeProcess` must be deferred.

## Findings worth keeping

1. **`dbgshim` stopped shipping in the shared runtime after .NET 6.** On this machine it
   exists for 2.1–6.0 only, not 8/9/10. It now comes from the RID-specific NuGet package
   `Microsoft.Diagnostics.DbgShim.win-x64`. Anything documenting "find dbgshim next to
   coreclr" is stale. Affects ROADMAP §4F and the Rust arm equally.
2. **ClrDebug's COM wrappers must be rooted.** `CorDebug` / `CorDebugProcess` held only in
   a local get collected once the callback returns, the RCW releases, and the debugger
   silently detaches — presenting as "no events arrive", which looks nothing like a
   lifetime bug. This is precisely the use-after-invalidation class that ROADMAP §10.1
   argues Rust could encode in the type system; here it cost four runs.
3. **ClrDebug does not auto-continue.** `CorDebugManagedCallbackEventArgs.Continue`
   defaults to false, so an unhandled event freezes the debuggee permanently. Subscribe
   `OnAnyEvent` and set it.
4. **The ClrDebug API itself is not the risk.** ~300 lines of first-draft debugger code —
   launch, attach, metadata lookup, breakpoint, full recursive value walk — produced
   exactly one compile error (an ambiguous `mdFieldDef` conversion). Typed event args,
   `Extensions.As<T>()`, `Extensions.EnumFields()` all behave. Time to first attach was
   hours. That is a data point in favour of the C# arm that stands regardless of how the
   handshake resolves.
