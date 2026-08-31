# S0 Rust arm — port spec

> **Status 2026-08-30: BUILT, and it reproduces the expected result exactly.** The port
> below was followed as written and worked on the first run — identical counts and
> identical checksum. Measurements and the decision they support: **`RESULTS.md`**.
> This file is kept as the spec it was, so the port can be re-derived or re-done.

The C# arm works and is validated. **This is a port of a known-good call sequence, not an
exploration.** Everything below was verified against a live .NET 10 process on
2026-08-30; anything that differs is a bug in the port, not a discovery.

Reference implementation: `src/Harness.CSharp/Program.cs` (orchestration) and
`Walker.cs` (the measured operation).

---

## 1. The working ICorDebug sequence

Verified. Do not deviate; four of the five things that went wrong in the C# arm were
deviations from this.

```
 1. Start the debuggee as a normal child process (NOT launch-suspended).
    Poll its module list until coreclr.dll appears; that path is needed in step 3.
    Launch-under-debugger via CreateProcessForLaunch/RegisterForRuntimeStartup is
    deliberately out of scope (ROADMAP §10.4) — it is not on the measured path.

 2. Load dbgshim.
    Windows: dbgshim.dll from NuGet `Microsoft.Diagnostics.DbgShim.win-x64`.
    NOTE: newest published version is 9.0.661903 — there is NO 10.x, and dbgshim
    stopped shipping inside the shared runtime after .NET 6. The 9.0 shim drives a
    .NET 10 target correctly (verified).

 3. CreateVersionStringFromModule(pid, coreclrPath) -> version string
    e.g. "00000004;00008ad0;00007FFECF150000"

 4. CreateDebuggingInterfaceFromVersion(version) -> ICorDebug

 5. ICorDebug::Initialize()

 6. ICorDebug::SetManagedHandler(callback)
    The callback object MUST implement ICorDebugManagedCallback, 2, 3 and 4.
    CoreCLR terminates the debuggee if ICorDebugManagedCallback2 is missing.

 7. ICorDebug::DebugActiveProcess(pid, win32Attach = FALSE) -> ICorDebugProcess
```

### 1a. The rule that cost a day

**NEVER call `ICorDebugController::Continue` from inside a managed callback.**

ICorDebug's stop-go model does not tolerate re-entrant continue. Doing it tears the
debuggee down, and it presents as `CreateProcess` followed immediately by `ExitProcess`
with the debuggee dying before `Main` — indistinguishable at first sight from an attach
failure. netcoredbg never continues inline.

Required shape:

```
on_event(e):
    do all work for e            # breakpoint walk, breakpoint arming, etc.
    if e is ExitProcess: signal done; return      # do NOT continue a dead process
    queue.push(e.controller)     # continue happens elsewhere

pump_thread:
    for controller in queue: controller.Continue(FALSE)
```

Dispatch **every** event from one handler. Separate per-event subscriptions cannot
guarantee that the work for an event completes before that event is continued.

### 1b. Arming the breakpoint

On `LoadModule` where the module name ends with `Debuggee.dll`:

```
GetMetaDataInterface(IID_IMetaDataImport)      -> IMetaDataImport
FindTypeDefByName("Debuggee.Program", 0)       -> mdTypeDef
EnumMethodsWithName(typeDef, "Probe")          -> first mdMethodDef
ICorDebugModule::GetFunctionFromToken(token)   -> ICorDebugFunction
ICorDebugFunction::CreateBreakpoint()          -> ICorDebugFunctionBreakpoint (IL offset 0)
Activate(TRUE)
```

No PDB, no line mapping. Break by metadata token only (ROADMAP §10.4).

### 1c. Getting the value to walk

On `Breakpoint`: `thread->GetActiveFrame()` -> QI `ICorDebugILFrame` ->
`EnumerateArguments()` -> argument **0** is the `Workspace ws`. `Probe` is static, so
there is no `this` at index 0.

---

## 2. The measured operation — must match exactly

Both arms must produce **identical counts and an identical checksum**. A faster arm that
walked less is not a result (ROADMAP §10.6.3).

```
visit(value, depth):
    values += 1
    if depth >= max_depth: capped += 1; return

    t = value.Type
    if t in {Class, Object, String, SZArray, Array, ByRef}:
        r = value as ICorDebugReferenceValue
        if r.IsNull: nulls += 1; return
        value = r.Dereference(); t = value.Type

    match t:
      String:
        s = value as ICorDebugStringValue
        len = s.Length
        if len > 0: s.GetString(len + 1)
        strings += 1; mix(len); return

      SZArray | Array:
        a = value as ICorDebugArrayValue
        n = a.Count; mix(n)
        for i in 0..n-1:
            elements += 1
            visit(a.GetElementAtPosition(i), depth + 1)
        return

      Class | Object | ValueType:
        o = value as ICorDebugObjectValue
        cls = o.Class; objects += 1
        for field in EnumFields(metadata_for(cls.Module), cls.Token):   # enumeration order
            fv = o.GetFieldValue(cls, field)     # on failure: failures += 1; continue
            fields += 1
            mix(field as i32)
            visit(fv, depth + 1)
        return

      primitives (Boolean Char I1 U1 I2 U2 I4 U4 I8 U8 R4 R8 I U):
        g = value as ICorDebugGenericValue
        size = value.Size; if size <= 0 or size > 8: return
        buf = [0u8; 8]; g.GetValue(&buf)
        mix(i64::from_le_bytes(buf))            # full 8 bytes regardless of size
        return

      default: return
```

**Checksum** (order-sensitive, wrapping 64-bit):

```
checksum = (checksum * 1099511628211) XOR v          # FNV prime, wrapping multiply
```

Cache `IMetaDataImport` per module, keyed on module base address. Metadata lookups are
otherwise a large fraction of the cost and would not be comparing what we mean to compare.

---

## 3. Expected result

Depth 9, `max_depth` 64, 25 hits, 5 warmup discarded. The Rust arm **must** reproduce —
and **did**, on its first run:

```
values=7669  objects=512  fields=4091  elements=3577  strings=2045
nulls=512    capped=0     failures=0
checksum=0x75D522212143DBAA
```

C# arm baseline (hibernation-dirty machine, provisional): median **264.4 ms**,
p95 320.0 ms, peak RSS **66.1 MB**. ~34.5 µs per value visit.

Both arms get re-measured on a cold-booted machine before anything is decided
(`python tools/bench_ready.py` must print CLEAN).

Pass/fail thresholds: ROADMAP §10.3.

---

## 4. Rust-specific work

The port itself is mechanical. The real work — and the whole reason S0 exists — is the
binding layer:

1. **ICorDebug interface declarations.** Not in `windows-rs`. Either hand-declare the ~20
   interfaces the sequence above touches, or generate from
   `refs/runtime/src/coreclr/inc/cordebug.idl`. Interfaces needed: `ICorDebug`,
   `ICorDebugProcess`, `ICorDebugController`, `ICorDebugAppDomain`, `ICorDebugModule`,
   `ICorDebugFunction`, `ICorDebugFunctionBreakpoint`, `ICorDebugBreakpoint`,
   `ICorDebugThread`, `ICorDebugFrame`, `ICorDebugILFrame`, `ICorDebugValue`,
   `ICorDebugReferenceValue`, `ICorDebugObjectValue`, `ICorDebugArrayValue`,
   `ICorDebugStringValue`, `ICorDebugGenericValue`, `ICorDebugClass`, `IMetaDataImport`,
   plus the `ICorDebugManagedCallback` 1–4 family and the various `*Enum` types.

2. **`ICorDebugManagedCallback` as a callee.** The highest-risk item: mscordbi calls
   *into* Rust, so a vtable the runtime can invoke must be produced. `windows-rs`
   `#[implement]` handles this on Windows. On Linux/macOS it is hand-built — which is why
   ROADMAP §10.6.2 requires a Linux smoke test before deciding, since Windows flatters
   this arm.

3. **dbgshim exports** — plain C ABI, `libloading` is enough.

4. **Lifetime encoding (optional, but it is the thesis).** ICorDebug values are
   invalidated by `Continue`. If the Rust arm ties value handles to a `Stopped<'_>` token
   so use-after-continue is a compile error, that is worth reporting even if the timings
   tie — it is the strongest argument in ROADMAP §10.1, and the C# arm produced two live
   instances of exactly that bug class in one session.
