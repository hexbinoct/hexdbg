# Upstream issue drafts, 2026-10-31

**Drafts only: nothing here has been filed, posted or sent** (the user's decision,
2026-10-31). One issue per cause, each ready to paste: title, environment, minimal repro,
expected and actual, source reference. Checked against `README.md` "Reported upstream"
(sharpdbg #47 to #59, netcoredbg #238 to #250): none of these four is among them. Before
filing, re-run each repro on the then-current release and search the tracker again; the
searches made for these drafts are noted under each.

Where hexdbg stands on each, so a reader knows what filing would and would not change: (a)
is worked around (`icordebug::proc::inherit_only_stdio` marks the leaked descriptors
close-on-exec; they stay open); (b) is worked around (`launch.rs` `StartGate`, and the
children watcher no longer loads mscordbi at all, `children.rs`); (c) and (d) are recorded
as `gap` / noted in `README.md` "The `T?` family" and do not affect hexdbg.

---

## (a) dotnet/runtime -- Unix debugger transport leaks both FIFO descriptors per session, inheritably

**Title:** Unix debugger transport: `TwoWayPipe` opens the `clr-debug-pipe` FIFOs without
`O_CLOEXEC` and `Disconnect` never closes them (2 fds leaked per debug session in the debugger)

**Environment:** Linux x64 (also by reading, macOS: same file). Runtime and mscordbi
10.0.13 (`refs/tags/v10.0.13`); the code is unchanged on `main` as of 2026-10-31. Debugger
side: mscordbi loaded through dbgshim 9.0.661903 (NuGet
`Microsoft.Diagnostics.DbgShim.linux-x64`).

**Repro (minimal):** any debugger process that runs more than one ICorDebug session in its
lifetime, one after another.

1. In one process, launch a .NET program under ICorDebug through dbgshim
   (`CreateProcessForLaunch` suspended, `RegisterForRuntimeStartup`, `ResumeProcess`; in the
   callback `Initialize`, `SetManagedHandler`, `DebugActiveProcess`), let it run to its
   `ExitProcess`, then `ICorDebug::Terminate` and release everything.
2. `ls -l /proc/<debugger pid>/fd`: two descriptors remain open on
   `/tmp/clr-debug-pipe-<debuggee pid>-<key>-in (deleted)` and `...-out (deleted)`.
3. Repeat: two more per session, for the life of the process.
4. Launch another program from the same debugger with plain `fork`/`exec` (or
   `CreateProcessForLaunch`): it inherits every earlier session's pair, since the
   descriptors are not close-on-exec.

Measured 2026-10-31 (linux-x64, .NET 10.0.13): the fourth debuggee launched from one
debugger process held six such descriptors -- the pairs of the three sessions before it.

**Expected:** a session's transport descriptors are closed when the session ends, as on
Windows (`debug-pal/win/twowaypipe.cpp` `TwoWayPipe::Disconnect` lines 137-164 calls
`CloseHandle` on both handles in both connected states), and are never inherited by a child
the debugger starts (`O_CLOEXEC`).

**Actual:** both stay open in the debugger for the life of the process, and are inherited
by every process it starts afterwards.

**Source** (`src/coreclr/debug/debug-pal/unix/twowaypipe.cpp`, v10.0.13):
- `Connect` (debugger side), lines 60 and 66: `open(m_outPipeName, O_WRONLY)`,
  `open(m_inPipeName, O_RDONLY)` -- no `O_CLOEXEC`.
- `WaitForConnection` (debuggee side), lines 87 and 93: the same two opens, no `O_CLOEXEC`.
- `Disconnect`, lines 161-175: only `unlink`s the names (and only in the `ServerConnected` /
  `Created` states); `m_inboundPipe` / `m_outboundPipe` are never `close`d, and the
  `ClientConnected` (debugger) state does nothing at all.
- `~TwoWayPipe` (`src/coreclr/debug/inc/twowaypipe.h` lines 41-44) calls `Disconnect` only.

**Suggested fix:** `O_CLOEXEC` on the four opens; `Disconnect` closes both descriptors (when
not `INVALID_PIPE`) in both connected states and resets them, as the Windows one does. Note
the comment at line 163: `Disconnect` is called from signal handlers; `close` is
async-signal-safe.

**Searched:** dotnet/runtime issues for `TwoWayPipe` and `clr-debug-pipe file descriptor`;
none reports this (#135113 and #135119 are about the same transport's timeout and its
unlinking, not the descriptors).

---

## (b) dotnet/diagnostics -- ship #6059: dbgshim's PAL re-runs mscordbi's `DllMain`, and two debug sessions in one process collide

**Owner, decided from the source:** dotnet/diagnostics. The `LoadLibrary` that re-runs
`DllMain` is dbgshim's own PAL copy (`src/shared/pal`), and the runtime's PAL already guards
it (dotnet/runtime#112285: `LOADAddModule` reports `pIsAlreadyLoaded` and
`LOADRegisterLibraryDirect` skips the attach; present in `v10.0.13`). The fix has landed in
diagnostics too -- **dotnet/diagnostics#6059** ("Avoid duplicate process attach for retained
PAL modules", merged 2026-09-25 to `main`, flowing to `release/11.0.1xx`) -- but no
released dbgshim contains it: `v9.0.661903` and `v10.0.750501` (the newest on NuGet,
2026-10-31) still call `DLL_PROCESS_ATTACH` on every load. So this is not a new bug report
but a request to service it, with a consequence #6059's description does not name (it cites
a transport lock asserting on a second init).

**Title:** Please ship #6059 in a 10.0 (and 9.0) dbgshim: a repeated `DLL_PROCESS_ATTACH` of
mscordbi replaces `g_pDbgTransportTarget`, so two debug sessions starting in one process
fail `DebugActiveProcess` with `CORDBG_E_TIMEOUT`

**Environment:** Linux x64, dbgshim 9.0.661903 and (by source) 10.0.750501; debuggee and
mscordbi .NET 10.0.13. One debugger process running several ICorDebug sessions, as an
adapter that serves several sessions, a test runner, or a debugger following child
processes does.

**Repro (minimal):** from one process, start two debug sessions at nearly the same time
(two threads; each `CreateProcessForLaunch` + `RegisterForRuntimeStartup` + `ResumeProcess`,
or each `CreateDebuggingInterfaceFromVersionEx` + `DebugActiveProcess` on its own
debuggee). Made deterministic: attach to a process stopped with `SIGSTOP` (so the attach
waits inside `DebugActiveProcess`, having read the transport target once); meanwhile let any
other dbgshim call load mscordbi (another session's `CreateDebuggingInterfaceFromVersion*`,
or a `RegisterForRuntimeStartup` registration's callback for another process); then
`SIGCONT` the first process.

**Expected:** each session attaches to its own debuggee.

**Actual:** the interrupted attach fails `CORDBG_E_TIMEOUT` (0x80131C08) 10 s after the
continue, every time in the deterministic form (6 of 6); four plain launches at once from
one process failed 3 of 4, nearly every run. strace shows a second transport thread of the
attaching thread opening the same debuggee's FIFOs 5 ms after the first; the debuggee's
session takes the second `SessionRequest` as a protocol error and shuts its transport down
for good.

**Source:**
- dbgshim's PAL, `src/shared/pal/src/loader/module.cpp` at `v9.0.661903` and `v10.0.750501`:
  `LOADAddModule` finds the already-loaded handle, bumps its refcount and returns the
  existing module; `LOADRegisterLibraryDirect` then calls
  `LOADCallDllMainSafe(module, DLL_PROCESS_ATTACH, ...)` whenever `module->pDllMain` is set,
  whether the module is new or not. (Lines 1290-1340 and 1361-1410 in the copy read for this
  draft; check against the tag before filing.) `dbgshim.cpp` `CreateCoreDbg` (line 180 in the
  same copy) is that `LoadLibraryW` for every ICorDebug dbgshim makes, including the one it
  makes before every `RegisterForRuntimeStartup` callback.
- mscordbi, `src/coreclr/debug/di/cordb.cpp` (runtime v10.0.13) lines 203-241: the
  `DLL_PROCESS_ATTACH` case assigns `g_pDbgTransportTarget = new DbgTransportTarget()` (line
  235) and `Init()`s it, unconditionally -- correct only if the attach runs once per process,
  which Windows guarantees and dbgshim's PAL does not.
- The three reads an attach makes of that global, between which a replacement lands:
  `di/dbgtransportpipeline.cpp` line 294 (`DbgTransportPipeline::DebugActiveProcess`, then
  `GetTransportForProcess` and `WaitForSessionToOpen(10000)` -> `CORDBG_E_TIMEOUT`, lines
  297-304); `di/shimremotedatatarget.cpp` line 172 (`BuildPlatformSpecificDataTarget`, right
  after); `di/remoteeventchannel.cpp` line 104 (`NewEventChannelForThisPlatform`, at the
  first event's dispatch). A replacement between two reads leaves the pid's transport in the
  old target's list, so the next read makes a second transport to the same debuggee.

**Workaround we use:** one session start at a time per process, from before dbgshim makes the
ICorDebug until the session's first managed callback; and `RegisterForRuntimeStartup3` with
a library provider that refuses mscordbi wherever the callback's ICorDebug is not needed, so
those registrations load nothing.

**Searched:** dotnet/diagnostics `module.cpp` history (found #6059); its issues for
`DLL_PROCESS_ATTACH`: nothing beyond #6059.

---

## (c) sharpdbg -- `object.Equals(noneInt, null)` answers `false`; boxing a null `Nullable<T>` makes a non-null box

**Title:** Evaluating `object.Equals(noneInt, null)` with `int? noneInt = null` answers
`false` (C# and the runtime: `true`): `box` of a `Nullable<T>` allocates a `Nullable<T>` box
instead of following ECMA-335's nullable box rule

**Environment:** sharpdbg 0.1.17, commit `293d77f` (2026-09-02); .NET SDK 10.0.402, runtime
10.0.13; linux-x64. Verified live 2026-10-31 through hexdbg's difftest (`generics` scenario).

**Repro:**

```csharp
int? noneInt = null;
int? someInt = 7;
System.Diagnostics.Debugger.Break(); // or a breakpoint here
```

At the stop, evaluate `object.Equals(noneInt, null)`.

**Expected:** `true` -- what the compiled expression returns (`box` of a `Nullable<int>`
whose `HasValue` is false is a null reference, ECMA-335 III.4.1; `object.Equals(null, null)`
is true). `object.ReferenceEquals(noneInt, null)` is `true` likewise.

**Actual:** `{"success": true, "result": "false", "type": "bool"}`.

**Source:** `src/SharpDbg.Infrastructure/Debugger/ExpressionEvaluator/Cil/CilInterpreter.cs`
at `293d77f`: `OpCodes.Box` (line 339) calls `BoxAsync` (line 961), which always allocates an
object of the target type (`NewParameterizedObjectNoConstructorAsync` with
`targetType.Class`) and copies the value's bytes into it. For a `Nullable<T>` target that is a
boxed `Nullable<T>` struct: never null, and of the wrong type when it has a value. The rule:
`HasValue` false -> push null; true -> box the `T` held in `value` (a `T` box, not a
`Nullable<T>` one).

**Searched:** sharpdbg issues by title (the first page, #28 to #59, the newest; the older page not read); none on `Nullable`, boxing or `Equals`.

---

## (d) sharpdbg -- a null result from a shared generic is typed `System.__Canon`

**Title:** `people.Find(p => p.Age > 100)` that finds nothing is typed `System.__Canon`
instead of `Person`

**Environment:** sharpdbg 0.1.17, commit `293d77f`; .NET SDK 10.0.402, runtime 10.0.13;
linux-x64. Verified live 2026-10-31 through hexdbg's difftest (`linq` scenario).

**Repro:**

```csharp
public sealed class Person(string name, int age) { public string Name { get; } = name; public int Age = age; }

var people = new List<Person> { new("Ann", 34), new("Bo", 27), new("Cyd", 41) };
System.Diagnostics.Debugger.Break();
```

At the stop, evaluate `people.Find(p => p.Age > 100)`.

**Expected:** `null` of type `Person` (namespace-qualified as sharpdbg renders types; in the
corpus `Linq.Person`) -- the expression's static type, `T` of `List<Person>`. A null
reference has no runtime type, so the type to show is the declared one.

**Actual:** `{"success": true, "result": "null", "type": "System.__Canon"}`. `List<T>.Find`
over a reference type runs as shared canonical code, and the returned null reference's
`ExactType` is the canonical `System.__Canon` -- an implementation detail of code sharing,
not a C# type.

**Source:** `src/SharpDbg.Infrastructure/Debugger/ManagedDebugger_VariableValues.cs` at
`293d77f`, `GetCorDebugReferenceValue_Value_AsString` (line 218): for `IsNull` it names
`corDebugReferenceValue.ExactType` (lines 220-224). For a value the evaluator computed, the
type should come from the expression's static type (the compiled expression knows it: `T`
substituted with the receiver's type argument), at least whenever `ExactType` is
`System.__Canon`.

**Searched:** sharpdbg issues by title (the first page, #28 to #59, the newest; the older page not read); none on `__Canon` or a null's type.
