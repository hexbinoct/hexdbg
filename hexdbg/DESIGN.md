# hexdbg engine — design

> **Status 2026-09-06: built to and beyond, and Phase 1 is finished.** Milestones 1–3 (§7
> and the two after it, stepping and `set`) were delivered on 2026-09-01; since then the
> engine is the fourth arm in all 37 difftest scenarios, green, and every surface §8 listed
> as out of Phase 1 except hot reload, interop and attach-by-name is in (exception filters,
> function breakpoints, the thread list, conditions, attach by pid, source path resolution;
> the §7 table says where).
>
> **Phase 2 (value presentation, `ROADMAP.md` §4C) has since landed four surfaces**, each
> with a corpus program and scenario of its own and each measured on both oracles before it
> was written: `$exception`, `[DebuggerDisplay]` (`display.rs`), `[DebuggerBrowsable]`
> (`browsable.rs`) and collection views with a `Raw View` node (`collections.rs`), the last
> of which also let the evaluator answer `list.Count` and `list[i]` without a func-eval.
> **This means §7's milestone-1 expectations below are now history, not description** — it
> predicts `lookup` expanding to fields only "where both oracles show properties or a
> collection view", and hexdbg shows a view of its own. `[DebuggerTypeProxy]` was measured
> and moved to Phase 3, because a proxy's members are computed by user code and constructing
> it is a func-eval.
> Everything in §3–§6 is as written, with one addition §4 did not foresee: a value node stores the *path* it was
> reached by (local, member, element, expression) and re-fetches along it on every read,
> because an `ICorDebugObjectValue` is a snapshot and a node holding one goes stale after
> a `setVariable`. difftest's self-check caught that on the first ported run; §4's
> ownership argument covers *validity* across a resume, not *freshness* within a stop.
>
> **Phase 3, the expression evaluator, is decided (2026-09-10) and planned in
> `EVALUATOR.md`**: Rust, two new crates with a `Memory` trait between them, Roslyn as an
> offline oracle only. The `evaluate` row in §7 describes Phase 1 and is superseded by it.
>
> **The debugger's own variables (2026-10-04).** `FrameInfo::pseudo` carries them per frame
> and `frames::locals` lists them ahead of the program's, so `Locals`, `Scopes`' count and
> an expression all see the same list: `$exception` on every frame of a thread that is
> throwing or handling one, `$returnValue` on the frame a step just returned to
> (`session::return_value_after_step_out`, read at the `StepComplete` with `STEP_RETURN`
> and dropped with the stop). They are read-only: `setVariable` on a `$` name is refused.
> **Since 2026-10-24 a step over adds its calls' values** (`returns.rs`, ROADMAP §4C): a
> `<Type>.<Method> returned` row per call of the stepped statement and `$returnValue` for the
> last, read *during* the step at native breakpoints on each call's return address, the one
> place the runtime reads a return register. This is the one pseudo-variable that crosses a
> `Continue`, so it is not held as an `ICorDebugValue` (stop-scoped, §4): the hit keeps a
> strong handle on an object (durable) or the bytes of a primitive, `Process::return_watch`
> holds them with the breakpoints until the stop that ends the step, which moves them into
> `Stopped::step_returned` -- only when it is a step stop on the frame the step started on --
> and drops the rest. The values are made again at the stop (`ICorDebugEval::CreateValue`
> for a primitive, which runs nothing) and the handles disposed when the stop ends.

Phase 1 of `../ROADMAP.md` §7, written 2026-09-01 before the first line of engine code, as
`NEXT.md` asked. This is the record of the decisions the spike did *not* make: crate layout,
what is reused from `spike-s0/src/harness-rust/` and what is rewritten, the threading
invariant, and the first milestone difftest scores. Where a choice is a judgement call it
says so; where it is forced by a recorded fact it names the fact.

The language decision is not re-argued here — `../WHY-RUST.md`.

## 1. What the engine has to be

Three consumers, in the order they arrive:

1. **difftest**, as the third arm (`ROADMAP` §6.1 always wanted three). A DAP adapter over
   stdio that the harness can `argv()` like the two oracles, so every divergence between us
   and them lands in the existing triage flow and the 3,437 recorded judgements already say
   which oracle behaviour is a gap and which is the reference.
2. **Editors**, over the same DAP binary (Phase 8 wants `launch.json` compatibility with
   `vscode-csharp`).
3. **Agents**, in-process (`ROADMAP` §5, Phase 4). Not built now, but it constrains the
   layering: the agent surface must be able to render a frame, expand a graph to a budget,
   and collect at a logpoint *without going through DAP*. So the engine API is the product
   and DAP is one thin front door over it. *(A first, experimental cut was built
   2026-10-24 exactly so -- `Request::Snapshot`, `Request::Trace` and `hexdbg mcp`, §11.)*

## 2. Crate layout

One Cargo workspace at `hexdbg/`:

```
hexdbg/
  Cargo.toml                 workspace
  DESIGN.md                  this file
  crates/
    icordebug/               the raw COM surface. All `unsafe` FFI lives here and nowhere else.
      src/com.rs             Guid, HRESULT, ComPtr, Interface — ported from the spike
      src/bindings.rs        GENERATED by ../tools/gen_cordebug.py from refs/coreclr-inc. Never edited.
      src/shim.rs            dbgshim: locate, launch (CreateProcessForLaunch / RegisterForRuntimeStartup /
                             ResumeProcess), attach (CreateVersionStringFromModule / CreateDebuggingInterface…)
      src/callback.rs        ICorDebugManagedCallback 1–4 as a hand-built COM object, forwarding every
                             callback as an `Event` value to a channel. Holds no debugger state.
      src/proc.rs            find_coreclr per platform — ported, including the macOS lessons
      src/wide.rs            UTF-16 helpers
    ppdb/                    portable PDB reader. Pure Rust, no COM, tested offline against corpus PDBs.
    engine/                  sessions, launch/attach, breakpoints, stepping, frames, scopes, values.
                             No protocol types. This is where the agent surface will attach.
    hexdbg/                  the `hexdbg` binary: DAP over stdio. Framing, JSON, request dispatch, nothing else.
```

**Reused from the spike, as ports:** `com.rs` (unchanged), `callback.rs` (the four vtables,
the interior-pointer object, the IUnknown thunks — generalised so that every callback
becomes an `Event` instead of two hard-coded handlers), `shim.rs` (extended with the launch
exports), `proc.rs` (unchanged, all three platforms; the macOS "a fallback must not answer
a poll" fix is preserved), `wide.rs`.

**Spike-only, not carried:** `walker.rs` (the measured operation), `main.rs` (timing,
report, argv). `spike-s0/` stays untouched as the record of the measurement.

**Rewritten, not ported:** `cordebug.rs`. The spike hand-declared the ~20 interfaces it
called, with `usize` placeholders for slots it never used. Phase 1 needs ~60 interfaces
and will grow to the full surface, and `WHY-RUST.md` lists vtable correctness as a cost we
own: "slot order is extracted mechanically … never typed from memory". So the bindings are
generated. `tools/gen_cordebug.py` reads `cordebug.idl` and `cor.h`, emits one
`#[repr(C)]` vtable struct per interface with every slot typed from the IDL signature, the
IID, the enums and the by-value structs, and a size assertion per vtable so a miscounted
slot is a compile error rather than a call into the wrong function. The generated file is
committed (the IDL is fetched, not committed); the generator is the source of truth, and a
hand edit to `bindings.rs` is a bug by definition.

Types the generator cannot map are emitted as `usize` slots with a `// UNMAPPED:` comment
and reported on stderr, so the coverage is visible rather than assumed.

## 3. The threading invariant

Hard-won fact 1 in `NEXT.md`: **never call `Continue` from inside a managed callback**. It
tears the debuggee down and presents as an attach failure. The spike enforced it by
convention (a pump thread). The engine enforces it by ownership:

```
 mscordbi threads          controller thread                    DAP thread
 ───────────────           ─────────────────                    ──────────
 callback thunk ──Event──▶ owns ICorDebug, ICorDebugProcess,   reads stdin, parses
   (AddRef the args,        modules, breakpoints, the Session   requests, sends them
    send, return S_OK)      state machine. Sole caller of       ──Request──▶ controller,
                            Continue/Stop/Step.                 blocks on the reply.
                            Emits DAP events ──▶ writer thread ◀── responses
```

* The **callback object** holds a `Sender<Event>` and nothing else. It cannot call
  `Continue` because it does not have a controller: the process handle lives on the
  controller thread and is not `Clone`d out. The controllers mscordbi passes to a callback
  (`ICorDebugAppDomain` / `ICorDebugProcess`) are carried inside the `Event` so the
  controller thread continues on the right one, but the thunk itself only forwards.
* The **controller thread** is a single consumer of one channel carrying both `Event`s and
  `Request`s, so every ICorDebug call between two `Continue`s happens on one thread in a
  known order. ICorDebug is free-threaded, but one owner is what makes §4's lifetime
  encoding trivial rather than clever.
* The **DAP thread** never touches ICorDebug. It turns JSON into `Request`s and waits.
  Long-running requests (`launch`) reply when the controller reaches the state the
  protocol wants (`launch` replies once the process is attached and the entry breakpoint is
  armed; `configurationDone` is what actually lets it run).
* A thread-local **"inside a callback" guard** is set by every thunk for the duration of
  the call. `Session::continue_()` refuses — with an error naming the invariant — if it is
  set on the calling thread. That turns the failure `NEXT.md` describes from a silent
  teardown into a loud error, and it is unit-testable without a debuggee.

Callbacks that are not stops (`LoadModule`, `CreateThread`, `LoadAssembly`, …) are handled
on the controller thread (bookkeeping: register the module, load its PDB, bind pending
breakpoints, arm the entry breakpoint) and then continued immediately. Stops (`Breakpoint`,
`StepComplete`, `Break`, `Exception`, the entry breakpoint) transition the session to
`Stopped` and emit a DAP `stopped`; nothing continues until a request says so.

`ExitProcess` is not continued (there is nothing to continue; the spike learned that too).

## 4. The lifetime encoding — the thing WHY-RUST promised

ICorDebug objects come in two kinds and the API does not distinguish them:

* **Durable** across `Continue`: `ICorDebug`, `ICorDebugProcess`, `ICorDebugAppDomain`,
  `ICorDebugModule`, `ICorDebugFunction`, `ICorDebugClass`, `ICorDebugBreakpoint`,
  `ICorDebugThread` (the object; not its frames).
* **Stop-scoped**: `ICorDebugChain`, `ICorDebugFrame`, `ICorDebugValue` and everything
  under it, `ICorDebugStepper` (in the sense that its result is a new stop). Holding one
  across `Continue` yields confident nonsense.

The engine keeps them apart by construction:

```rust
pub enum Session { Idle, Launching(..), Running(Running), Stopped(Stopped), Exited(i32) }

pub struct Running { process, modules, breakpoints, .. }       // durable handles only
pub struct Stopped { running: Running, thread, reason,
                     frames: Vec<FrameSlot>, values: ValueTable } // stop-scoped handles live HERE

impl Stopped {
    pub fn frames(&self) -> impl Iterator<Item = Frame<'_>>;   // borrows self
    pub fn value(&self, id: ValueId) -> Option<Value<'_>>;     // borrows self
    pub fn resume(self) -> Running;                            // consumes self
    pub fn step(self, kind: StepKind, jmc: bool) -> Running;   // consumes self
}
```

Two layers of enforcement, and both are needed:

1. **Compile time**, for Rust callers (the engine's own code, and Phase 4's in-process
   agent host): `Frame<'s>` and `Value<'s>` borrow the `Stopped`; `resume(self)` takes it
   by value; the borrow checker refuses any use after. This is the compile-error-for-a-bug-
   class argument, delivered rather than promised.
2. **Run time**, for protocol callers: DAP `frameId` and `variablesReference` are integers
   the client can send back at any time. They index tables *inside* `Stopped`, so when the
   session resumes the tables — and every `ComPtr` they root — are dropped with it. A stale
   id after a resume answers "not stopped", never a value. The tables are also the rooting:
   nothing an id can name is released while the stop lasts (hard-won fact 2).

`Running` must not be able to hold a `ComPtr<ICorDebugValue>`. That is checked by the
types it is made of, and by a test that the `Stopped` → `Running` transition drops every
value handle (a `Drop` counter on the table).

**A stop re-established in place (2026-10-24, set next statement).** `Continue` is not the
only thing that ends a stop's handles: `ICorDebugILFrame::SetIP` moves a thread without
running the process, and the runtime throws that thread's frames away as it does
(`CordbThread::SetIP` ends in `CleanupStack`). So a `goto` is a `Stopped` → `Stopped`
transition: the process, the controller the next `Continue` belongs to, and every durable
handle stay; the frame table, the walked-thread index and the value table are replaced, the
generation moves on (every `frameId` and `variablesReference` the client holds now answers
"stale", as after a resume), `$returnValue` goes (it belonged to the call site the thread has
left), and the stop is reported again, reason `goto`, on the moved thread. Done in place on
`Stopped`'s fields (`Controller::goto`) rather than by consuming and rebuilding it, because
nothing about the stop but its stop-scoped tables changes. `engine/tests/goto.rs` checks
that an old frame id answers stale and that the new frame reads the moved IP.

**An address is stop-scoped too, and shorter-lived than a handle (2026-10-24, `readMemory` /
`writeMemory`, `memory.rs`).** A value's `memoryReference` is a raw address, which no
generation can make answer "stale": the client may send it back at any time. Two rules keep
that safe. A read is harmless whatever the address names, so `readMemory` takes any address
while stopped and reads what is there. A write is not: it is checked against the regions
the value table recorded as it handed references out (`ValueTable::note_region`: start,
extent, what the bytes hold), which die with the table at a resume or a `goto` -- **and
are forgotten earlier, at the start of every func-eval** (`Controller::func_eval`), because
the program then runs, may allocate, and the GC may compact: an address read before a call
can afterwards be another object's header. Within one stop nothing moves, so a region
recorded since the program last ran is exactly what it says. A write lands only inside one
whose bytes hold no object reference and no runtime header (ROADMAP §4E lists what is
refused and why); `engine/tests/memory.rs` checks each class, and that a write after a
func-eval is refused until the variable is read again.

**Registers are read, not held (2026-12-20, `showRegisters`, `registers.rs`).** A
`Registers` scope's node names a frame of the stop by its index and a group (the scope, its
flags, its vectors) -- no `ICorDebugRegisterSet`. Each expansion asks the frame for a fresh
set and drops it before answering, so the node dies with the value table at a resume or a
`goto` like every other and a stale reference answers "stale". A register's
`memoryReference` is an address offered for reading only: it is not a region the value table
records (`note_region`), so `writeMemory` there is refused unless some value of the stop
names the same bytes. Which registers a frame has is decided by the runtime's own answer to
"is this the leaf" (whether `GetThreadContext` copied the leaf context in), not by the
frame's position, and a caller is cut to the registers an unwind restores, because
`GetRegistersAvailable` claims the volatile ones too (measured on osx-arm64: `0xffff...ffff`
for the leaf and its caller alike, and the caller's `x0`-`x18` equal to the leaf's).

## 5. Launch, attach, and `stopAtEntry`

The spike started the debuggee as an ordinary child and attached once `coreclr` was mapped.
That is fine for a benchmark and wrong for a debugger: `Main` can run before the attach
completes, so no breakpoint set before launch is guaranteed to be armed in time, and
`stopAtEntry` is impossible. `NEXT.md` records that `stopAtEntry` is **not optional** (§5
and sharpdbg#47).

Launch therefore uses dbgshim's launch path, the one netcoredbg uses on every platform:

```
CreateProcessForLaunch(cmdline, suspend=TRUE, env, cwd)  -> pid, resume handle
RegisterForRuntimeStartup(pid, startup_callback, token)   -> registered BEFORE the runtime starts
ResumeProcess(handle); CloseResumeHandle(handle)
  … startup_callback(pCordb) on a dbgshim thread:
       QI ICorDebug; Initialize(); SetManagedHandler(cb); DebugActiveProcess(pid)
  … then CreateProcess / CreateAppDomain / LoadAssembly / LoadModule callbacks arrive,
    with the runtime held until each is continued — before any managed code runs.
```

The order matters and is the reason not to spawn with `std::process::Command`: on Linux and
macOS, `RegisterForRuntimeStartup` creates the startup semaphore the runtime looks for, and
it has to exist before the runtime initialises. `CreateProcessForLaunch` takes no stdio
handles, so the debuggee's stdout/stderr are captured the way netcoredbg does it —
temporarily swap the debugger's own std handles for pipe ends around the call, restore them
after — and relayed as DAP `output` events. Our stdout is the DAP channel; a debuggee
inheriting it would corrupt the protocol on its first `Console.WriteLine`.

`stopAtEntry`: on `LoadModule` of the launched assembly, read `EntryPointToken` from the
PE's CLR header (file on disk; the path comes from `ICorDebugModule::GetName`), create a
breakpoint at IL offset 0 of that method, and report the hit as `stopped` reason `entry`.
Async `Main` (`<Main>` stub) is a known refinement, netcoredbg has it, and it is deferred
until a scenario asks.

Attach (`DebugActiveProcess` on a running pid) is the spike's path and stays as it was,
including the module poll. It is the second request, not the first milestone.

**Child processes (2026-10-24, `autoAttachChildProcesses`, off by default).** A debuggee
that starts another .NET program gets the program debugged in a session of its own, the way
VS Code's JavaScript debugger does for Node's children: the adapter sends DAP's
`startDebugging` reverse request (client capability `supportsStartDebuggingRequest`) with an
`attach` to the child's pid, and the client starts a second adapter process for it. The
engine's half (`engine/src/children.rs`) notices the child and holds it at its runtime's
startup, using the launch path's own mechanism from the outside:

```
watcher thread: the debuggee's tree (/proc/<pid>/task/*/children), looked at every 1 ms
  when the newest pid (/proc/loadavg) has changed, else every 50 ms
new descendant -> RegisterForRuntimeStartup(pid)   (no attach; nothing else)
its runtime reaches PAL_NotifyRuntimeStarted -> our callback: DebugEvent::ChildProcess,
  and the callback blocks -- the runtime waits for it to return, transport up, no managed
  code run
the child's adapter: DebugActiveProcess(pid) from its own process, then "TOKEN attached"
  on a loopback rendezvous the configuration names -> ChildProcess::release -> returns
```

Measured, and recorded so nobody re-derives them:

- **A registration in one process holds the runtime for a debugger in another.** The
  announcement goes to whoever made the named semaphores for the pid (`debugger.cpp`
  `Debugger::Startup`, after the transport and the RC thread are up), and the attach is the
  same `DebugActiveProcess` whoever makes it. 40 of 40 runs stopped on the first statement of
  the child's `Main`.
- **The window is 10-18 ms** from a `dotnet Child.dll` fork to its debugger transport (ten
  runs, linux-x64, load 5 on 4 cores). A 10 ms poll missed 1 in 20; the 1 ms look gated on
  the newest pid missed 0 of 40, and 1 of 40 with four busy loops beside it.
- **dbgshim calls back at once, holding nothing, for a runtime whose transport is already
  up** (its `IsCoreClrProcessReady`: the `clr-debug-pipe-<pid>-<key>-in` file). So a child
  first seen with that file present -- `<key>` its start time, `/proc/<pid>/stat` field 22 --
  is not registered for: it is announced as *found late* (`at_startup: false`), its session
  attaches to it running, and the parent's console says what it ran was not debugged. The
  first version took the immediate callback for a hold and announced a running child as
  caught.
- **A runtime whose announcement was answered waits for a debugger, forever.** It marks
  itself attached (`MarkDebuggerAttachedInternal`) and blocks at its first debugger event
  until one connects: released with no debugger, the child hung (40 s, measured). A debugger
  attaching after the release still works and finds `Main` not yet run. So a child no
  session attaches to -- the client refused, the attach failed, no word within 30 s, the
  parent's session ended -- is **abandoned**: the engine attaches and detaches once
  (`children::let_go`, through an `Engine` of its own) and it runs on undebugged. A child
  still held when its parent exits or its parent's session ends (a launcher that starts a
  child and returns) is given 5 s for the session being opened for it, then abandoned, and
  the session's end waits for the let-go: an adapter that exited holding a child would leave
  it waiting forever. That path is not driven by a test.

A child given to a session is not descended into: its own children are its session's (the
configuration passes `autoAttachChildProcesses` down with the other debugging settings, not
`program`/`args`/`env`). A child of a launched program is terminated with its session's
`disconnect`, as the program is; one of an attached program is detached from. The child's
`exited` code is 0, as for every attach on Linux (the parent reaps it; its session shows
the real code). macOS is built on `ps` (no pid counter, a 50 ms look, so fewer children are
caught at startup) and not run; Windows is not built (said on the console). Neither oracle
has the feature (netcoredbg and sharpdbg: no `startDebugging`, no child-process code); vsdbg
has none either.

## 6. Symbols: the portable PDB reader

There is no dependency to lean on here: the .NET reader is `System.Reflection.Metadata`,
which netcoredbg reaches by hosting the CLR in-process (`SymbolReader.cs`) — an enormous
amount of machinery for a table lookup. The portable PDB format (ECMA-335 metadata plus six
tables) is small and fully specified, so `ppdb` reads it directly:

* `#Pdb`, `#~`, `#Strings`, `#Blob`, `#GUID` streams; the `Document`,
  `MethodDebugInformation`, `LocalScope`, `LocalVariable`, `LocalConstant` tables; sequence
  point blob decoding with the hidden-line (`0xFEEFEE`) convention.
* Two queries the engine needs: **line → (method token, IL offset)** across every method in
  a document, for `setBreakpoints`; and **(method token, IL offset) → (document, line,
  column)** for `stackTrace`. Plus **local names by slot index at an IL offset**, honouring
  scope ranges — which is precisely the `foreach` variable finding in
  `difftest/README.md` (sharpdbg lists `n` out of scope; the IL hoists it, the PDB does not).
* Found beside the assembly (`X.pdb`), matched by the CodeView GUID in the PE debug
  directory so a stale PDB is refused rather than trusted. Embedded PDBs (deflated in the
  PE) are a later addition and cheap.

Tested offline against the corpus PDBs, with the source file as the oracle: every
`// BREAK:` marker line must resolve to a sequence point in the method that contains it.

**Sources from elsewhere (2026-10-24).** `ppdb` also reads a document's text when the PDB
embeds it (`EmbeddedSource`), the module's **SourceLink** map (`ppdb::SourceLink`, the
spec's wildcard rules as Roslyn's `SourceLinkMap` applies them) and each document's
checksum (SHA-1 or SHA-256). The network side is the engine's (`symbols.rs`), not
`ppdb`'s: `ppdb` stays pure, and the policy of what may be fetched belongs to the session.
A document whose path is no file here gets a `sourceReference` when its text is embedded,
or when SourceLink maps it to a URL the launch's `sourceLinkOptions` allows -- **nothing by
default**, since fetching is the user's call (ROADMAP §4D). The fetch happens at the
`source` request only, through `ureq` (rustls, platform verifier, the environment's proxy),
into a per-user cache keyed by URL, and the bytes must hash to the PDB's checksum (line
endings may differ) or the request is refused: a different revision of the file would put
the current line on the wrong statement while looking right. The settings travel to the
engine as their own request (`Request::SymbolSettings`, sent by the adapter before
`Launch`/`Attach`) rather than as a `LaunchConfig` field, so every caller that builds a
`LaunchConfig` is unchanged.

**Symbols from elsewhere (2026-10-24).** A module that loads with no PDB beside it, while
just-my-code is off, has its portable PDB looked up by the CodeView id's SSQP key in
`symbolOptions.searchPaths` and the Microsoft / NuGet.org servers when switched on
(`symbols::find_symbols`, in the load callback, before the module is numbered, so its
documents bind and are announced like any other's), cached, and checked against the id. Such
symbols make a module *readable*, not the user's: `is_user_code` stays false and its code is
left optimized, unless `suppressJITOptimizations` asks for it to be compiled for debugging --
the only way it can be given the JMC status a step needs to stop in it (§7's stepper is
always a JMC stepper; the runtime refuses that status on optimizable code).

## 7. What the first milestone answers, and how

`difftest` gets a `HexDbg` adapter (`argv`, `available`, `version`), and `basics.json` runs
with `hexdbg/net10.0` as a third arm. For that the binary must handle:

| request | Phase 1 answer |
|---|---|
| `initialize` | capabilities; then the `initialized` event |
| `launch` | §5; replies once attached; `stopAtEntry` honoured. Since 2026-11-01 (and for `attach`) the preference settings (CONFIGURATION.md, "Preference settings") are resolved -- configuration over the settings file over the recorded answer, key by key, `engine::Preferences::resolve` -- and sent to the engine as `Request::Preferences` before the launch, the way `SymbolSettings` is, rather than as a `LaunchConfig` field every caller builds; the engine reads them on its controller thread (`settings::preferences`, as `funceval`'s mode is), the adapter keeps its own copy for the lines, the capability and the routing it owns. `enableWriteMemory: false` sends DAP's `capabilities` event withdrawing `supportsWriteMemoryRequest`, since `initialize` answered before any configuration came |
| `attach` | added 2026-09-04 (README "Attach"): `processId`, the spike's path (`wait_for_coreclr`, `CreateVersionStringFromModule`, `CreateDebuggingInterfaceFromVersion`, `DebugActiveProcess`); the same session as a launch from the first callback on; no early symbol answers and no main-thread guess; a `disconnect` without `terminateDebuggee` detaches |
| `setBreakpoints` | resolve through `ppdb` (from the launched program's PDB even before the module loads); `verified: true` with the resolved line, or pending until the module that owns the document loads, then a `breakpoint` event. Since 2026-09-04: a `condition` per breakpoint through `condition.rs`, evaluated in the callback, a failure stopping with a message on the breakpoint; and netcoredbg's just-my-code skip at bind (a method whose runtime JMC status is false, or `[DebuggerHidden]` with the setting off) answered `verified: false` with the reason. A set that arrives while the process runs is bound under `Stop`/`Continue` on the controller thread (`synchronised`); the runtime counts stops, so a queued callback's own stop survives the pair. Since 2026-09-25: a `hitCondition` per breakpoint (`hitcount.rs`: `N`, `== N`, `>= N`, `> N`, `< N`, `<= N`, `% N`), parsed when set, an unreadable one said in the breakpoint's `message` and stopping at the hit as a failed condition does; the count moves only on a hit the condition passed, and a re-set of the line starts it again; and a `logMessage` (`logpoint.rs`), rendered at the hit in the top frame through `evaluate`, a refused `{expression}` rendered as its refusal in braces, written as an `output` event (category `console`, with `source` and `line`) in place of the stop |
| `setFunctionBreakpoints` | added 2026-09-04 (README "Function breakpoints"). A name is `[Module!]Ns.Type.Method[(params)]`, matched as netcoredbg matches it: trailing segments of the method's full name, parameters against the signature's C# spelling when given. Bound in every module with symbols as it loads, on the method's first visible sequence point; a re-set keeps a still-present name's id and bindings. A `condition` is the one operator grammar in Phase 1 (`condition.rs`: comparisons, `!`, `&&`, `||`, parentheses over literals and what `evaluate` resolves, compared by value), evaluated in the callback; one that cannot be evaluated stops and says so on the breakpoint |
| `breakpointLocations` | added 2026-09-25: for a line, or a range, of a document, the span of the sequence point the engine's own `resolve_line` would bind each line to (one per line and method, so a line with no code answers the line it moves down to; a range keeps only what starts inside it), from the loaded modules that own the document and the program's PDB before its module loads. Columns are the PDB's, 1-based |
| `modules` / `loadedSources` / `source` | added 2026-10-24 (ROADMAP §4A). `modules`: every loaded module not since unloaded, in load order, paged by `startModule`/`moduleCount` with `totalModules`; its id is its index in the session (a path is not unique and a dynamic module has none), the same id in the `module` event (`new`, and now `removed` on unload); `symbolStatus` in netcoredbg's words, `symbolFilePath` the PDB read, `isOptimized` from `ICorDebugModule2::GetJITCompilerFlags` read in the load callback after the debugger's own override (so `false` for everything with symbols, `true` for the framework as it ships), `isUserCode`, `addressRange` from base and size. `loadedSources`: one `Source` per document of every loaded module's PDB, de-duplicated by path, each announced once as a `loadedSource` event when its module loads (VS Code's Loaded Scripts view reads both). `source`: the text of a document embedded in its PDB (`EmbeddedSource` custom debug information, raw DEFLATE when its leading int32 is positive, inflated by `ppdb`'s own inflater; a byte order mark picks the decoding), by `sourceReference` or, with none, by path; a document gets a reference only when it is embedded **and** its path is not a file here -- a CI build's `/_/...` -- so a local build's files still open from disk. Nothing is read from disk for a client; no decompilation. Since 2026-10-24 (later) also a document its PDB's **SourceLink** map links to a URL the launch's `sourceLinkOptions` allows (vsdbg's attribute: URL patterns to `{ "enabled": bool }`, longest wins, nothing allowed by default; `symbolOptions.cachePath` for the cache), fetched at the `source` request, cached, and checked against the PDB's checksum (§6); a shape the adapter does not read in either attribute fails the launch, as a bad `funcEval` does. And `symbolOptions.searchPaths` / `searchMicrosoftSymbolServer` / `searchNuGetOrgSymbolServer` and `suppressJITOptimizations` (§6, "Symbols from elsewhere"): a module's `symbolFilePath` is then the cached PDB, `isUserCode` false |
| `readMemory` / `writeMemory` | added 2026-10-24 (ROADMAP §4E). `memoryReference` on `variables`, `evaluate`, `setVariable` and `setExpression` answers, for a client that sent `supportsMemoryReferences`: `0x` and hex, a reference's target (an object's start, an array's first element, a string's first character), a value type's home, a pointer's pointee. `readMemory` answers the readable prefix of `offset`/`count` from it, base64, the rest of the count as `unreadableBytes`; `writeMemory` writes all of `data` or refuses with why, only where §4's region rule allows, then `invalidated` (`variables`). Base64 is the adapter's own (no dependency added). With `enableWriteMemory: false` (2026-11-01) the capability is withdrawn at the launch and `writeMemory` refused |
| `disassemble` / `setInstructionBreakpoints` | added 2026-10-24 (ROADMAP §4E, `disasm.rs`). Every `stackTrace` frame of jitted code carries `instructionPointerReference` (`0x` and hex, the native IP). `disassemble`: exactly `instructionCount` rows around `memoryReference + offset`, decoded from the code of the methods the stop can name (its frames, and what their IL calls), a `??` row with `presentationHint: "invalid"` per byte of anything else; `symbol` the method, `location`/`line` from the IL-to-native map and the PDB, a call that provably lands on a known method's entry named in its text. `setInstructionBreakpoints`: a native breakpoint (`ICorDebugCode::CreateBreakpoint` on native code) at an instruction's first byte in known code, bound only at a stop; the hit is `instruction breakpoint`. `next`/`stepIn`/`stepOut` with `granularity: "instruction"`: one machine instruction, not a just-my-code stepper (ROADMAP §4A) |
| `configurationDone` | lets the process run |
| `threads` | the managed threads the runtime announced, by OS id, named as netcoredbg names them (2026-09-04, README "The thread list"): the `Thread._name` field when set, else "Main Thread" for the launched process's first thread, else "<No name>" |
| `stackTrace` | managed frames, `Ns.Type.Method(paramtypes)` naming, line/column from `ppdb`; internal (native transition) frames omitted in milestone 1 and noted. **Since 2026-10-24 (ROADMAP §4E) the awaiting callers follow the physical frames**: for each state machine's `MoveNext` on the stack, `frames::async_callers` walks the heap -- `<>t__builder.m_task` (the `AsyncStateMachineBox`), its `m_continuationObject`, through a box's `StateMachine`, a delegate's `_target`, an `AwaitTaskContinuation`'s `m_action`, a `ContinuationWrapper`, a `List<object>` (the first registered) or a combinator's promise that is itself a task -- to the next awaiting state machine, and lists each as `[Async] Ns.Type.KickoffMethod(params)` at the statement of the await it is suspended on (`<>1__state` indexes the PDB's `AsyncMethodSteppingInformation` awaits; the line is its yield offset's). No call is made in the program, so it is the same in every func-eval mode. Such a frame is **not a live frame** (`FrameInfo::logical`): `scopes`/`variables`/`evaluate`/`completions` answer from its state machine's fields (`this`, hoisted parameters and the locals hoisted across that await, the same mapping a live `MoveNext` uses, scoped at the yield offset); `stepInTargets` refuses it in words; stepping, `goto` and a step's depth count the physical frames only. Marked by the name prefix, as Visual Studio's Call Stack window marks them, and **no** `presentationHint`: VS Code 1.138 treats `subtle` as `deemphasize`, dimming the frame and folding two or more in a row into "Show N More Stack Frames" (read from its workbench bundle), which would hide the chain this exists to show; a `label` separator would be a row with an id that answers nothing. The chain ends at a continuation that is not a state machine (a blocking `GetResult` on `async Main`'s task, a `ContinueWith`), a task with no continuation yet or completed, or a task already visited |
| `scopes` | one `Locals` scope: `this`, arguments, then locals in scope at the IP. A state machine's hoisted locals come from its fields; a lambda's captured variables are lifted out of the `<>c__DisplayClass` environment (the `CS$<>8__localsN` local in the declaring method, `this` in the lambda body) under their own names, a captured `<>4__this` becoming `this`, and the `<>c` singleton hidden |
| `variables` | fields of objects, elements of arrays, boxed values unboxed. Phase 2 added statics under a `Static members` node, the collection views and `[DebuggerDisplay]`/`[DebuggerBrowsable]`/`[DebuggerTypeProxy]`. **Phase 3's M2b (2026-09-13) added property rows**: a property with no backing field gets a row whose value comes from *interpreting its getter*, with no func-eval, no allocation and no type initializer forced. An auto-property is still shown as its backing field, renamed - that row is a live value that expands and that `setVariable` can write through, where a getter's result is a synthetic that can do neither. A getter that would allocate, or that calls a method with no IL, is **listed and refused with the reason** rather than omitted or func-evaled |
| `evaluate` | identifiers, field access, array `.Length` and indexing, statics through a type name (simple, namespace-qualified, nested, or a base's static through the derived type, in C#'s lookup order from the frame's class outward). Since Phase 3's M1b (2026-09-12) also **literals, operators, casts and `sizeof`**, over primitives and over primitive-valued locals: `1u + 1`, `-(byte)3`, `"test" + ""`, `+10.5m`, `true && false`, `-intUnary`. Those need no func-eval and none is made; the result comes back as a synthetic, rendered by the same code that renders a value read out of the debuggee. The semantics are C#'s, diffed against Roslyn over 5,110 expressions (`hexdbg/EVALUATOR.md` §5, M1b). Since M2 (2026-09-13) also **properties**, answered by interpreting the getter: `error.Message` and a static property such as `test_static_child.static_i_p_parent` evaluate with no func-eval, and a getter that would allocate or call native code is refused with the reason. Since M3a (2026-09-14) also **method calls** — `mcTest3.Calc2(4, 5, 6.0f)`, `TestCallParentOverride.GetNumber()` through the override, `intToString.ToString()`, `MethodCallTest1.Calc1()` through a type name — bound by C# overload resolution and run through the same interpreter, still with no func-eval; a method answered in our own process instead (`String.Concat`, a primitive's `ToString`) is an **intrinsic**, and `hexdbg/EVALUATOR.md` §5 carries the rule for what may be one. **Still not** generic methods or methods on generic types, extension methods, indexers, `?.` outside a call chain, or an index that is not an integer literal. A static is read as memory holds it: if its type's initializer has not run the answer is `0`, where both oracles force the initializer with a func-eval (README "hexdbg as an arm: nc-evaluate"); Phase 3 decides that policy. Since 2026-11-01, with `enableDebugConsoleAssignment: true`, a `repl` evaluate that is one simple assignment (`eval::top_level_assignment`) is sent as the `setExpression` request its two sides make, and answered with its read-back (plus `invalidated`) |
| `continue` / `next` / `stepIn` / `stepOut` / `pause` | milestone 2 (`stepping.json`). A step is a `StepRange` over the statement's sequence-point span with a follow-up state machine (`session.rs` `step_follow_up`): compiler-generated code inside user code, a callee with no sequence points, a call's prologue, a module without symbols, and the return from any of those re-issue the step; a landing on a user point that is not the one the step started from (compared as a source span) is the stop. Just-my-code is applied per type and method from `DebuggerStepThrough` / `DebuggerNonUserCode` / `DebuggerHidden` (`module.rs`); `enableStepFiltering` (default on) steps through accessors and operators. A stop the runtime reports as several callbacks for one thread (`HasQueuedCallbacks`, asked per thread) is reported once, a step that ends on a breakpointed line reported as the step (decided 2026-09-28; both oracles agree); two threads hitting breakpoints at one synchronisation point are two stops, the second reported on the next `continue` without resuming. Async-aware (README "Async-aware stepping"): a step across an `await` plants breakpoints at the await's yield and resume offsets from the PDB's async stepping information, filtered on a strong handle to the state-machine object; a step out of an async method waits at its completion trailer and steps out to a caller below or just-my-code-steps in through `SetResult` to the caller's inline continuation. No func-eval. The runtime's stepper is always a JMC stepper, as netcoredbg's is; a step's range ends at the next visible sequence point. |
| `setVariable` / `setExpression` | milestone 3; until then `success: false`, capability unadvertised, and the adapter does **not** exit (sharpdbg#48 is the anti-pattern) |
| `disconnect` / `terminate` | terminate the debuggee, exit cleanly |

Value rendering, milestone 1, chosen to match what both oracles already agree on so that the
first divergences are about substance: primitives as C# literals (`true`, `1.5`, `97 'a'`),
strings quoted, `null`, objects as `{Ns.Type}`, arrays as `{int[5]}`; C# keyword type names
(`int`, `string`), generics as `System.Collections.Generic.List<string>`. Where the oracles
disagree with each other, the choice is written next to the code and the divergence is
triaged like any other.

**Expected divergences on the first run**, so nobody mistakes them for surprises: `names`
and `lookup` expanding to fields only (both oracles show properties or a collection view);
`names.Count` / `lookup.Count` refused; frame-name wording; the `setBreakpoints` message.
Each gets its own `gap` or `expected` entry, one cause per note, per `CLAUDE.md`.

After `basics.json`, the suite is the to-do list in `ROADMAP` §7 order: `stepping.json`,
the four ported stepping tests, `evaluate` (minimal), `set`.

## 8. What is deliberately not in Phase 1

From `NEXT.md`, restated so it binds: no expression evaluator beyond member access; no
value presentation beyond type-in-braces; no agent surface; no func-eval (which also means
no property getters, no `ToString()`); no threads beyond the list, hot reload, interop, or
attach-by-name. (Phase 2 has since taken value presentation, and Phase 3's M1b has taken
literals and operators — still with no func-eval, which is the point of doing them in the
binder rather than through `ICorDebugEval`.) Exception filters (2026-09-03), function breakpoints, the thread list,
conditions and attach by pid (2026-09-04) were on this list and are in, each with its
scenario green. One feature at a time, each with a
difftest scenario going green.

## 9. Tests

* `icordebug`: per-vtable size assertions generated with the bindings; the re-entrancy
  guard (§3) as a unit test.
* `ppdb`: the corpus PDBs, source markers as the oracle. Fails, does not skip, if `dotnet`
  is missing — a run that silently thins out is the failure mode this project keeps meeting.
* `engine`: an integration test that launches `corpus/Basics`, stops at entry, sets the
  `probe` breakpoint, continues, and asserts values the *source* says (`text == "hello"`,
  five numbers, `chain.Next.Name == "tail"`). That is the golden-value mode `NEXT.md` notes
  Phase 0 lacks, done small and where an independent truth exists.
* `difftest`: the real score. `ROADMAP` §8.1 — no feature without a scenario that fails
  before and is green after.
* `vscode-smoke` (repo root, added 2026-09-24): the real VS Code debug client driving the
  release build through a throwaway extension, in a portable VS Code that never touches the
  installed one. `difftest` proves two debuggers agree; it cannot prove VS Code can drive
  ours, because its DAP client is not VS Code's. Run after any change to the DAP surface
  (`npm test`; the verdict is the exit code and `out/report.json`).

## 10. Open questions, stated rather than hidden

* **Frame naming.** The oracles disagree with each other (`Basics.Program.Probe()` against
  `Basics.dll!Basics.Program.Probe(int[] numbers, …)`). Milestone 1 renders
  `Ns.Type.Method(paramtypes)` without the module prefix. It is a judgement, recorded here,
  and the differ will hold it to account.
* **Paging hints.** netcoredbg reports an array's count as `namedVariables`, sharpdbg
  reports neither. DAP intends `indexedVariables` for arrays; milestone 1 does that.
* **Async stepping** and **JMC policy** are the two places netcoredbg's engine carries the
  most hard-won knowledge (`ROADMAP` §3). Milestone 2 will read `stepper_async.cpp` and
  `jmc.cpp` before writing ours, and record what it takes from them.

## 11. The agent surface — first cut, experimental (2026-10-24)

`ROADMAP` §5 and Phase 4, the third consumer of §1, built as §1 said it must be: on the
engine's API, not through DAP. **Experimental: every name, shape, default and word of text
below is open to change**, and the questions at the end are the user's.

**What.** Two engine requests, and a front door.

* `Request::Snapshot { thread_id, frames, depth, budget }` → `Reply::Snapshot(String)`
  (`session.rs` `snapshot`, layout in `agent.rs`): the top `frames` frames of a thread, each
  frame's locals, each row opened `depth` levels below the locals, as text cut to `budget`
  characters with an explicit marker inside the budget. §5's "no round-trip tax" and "token
  budgeting": one call where a DAP client sends a request per node.
* `Request::Trace(TraceSpec { path, line, expressions, max_hits, condition, timeout })` →
  `Reply::Trace(TraceTable)`: resume, and at every hit of the line evaluate the expressions
  and go on without a visible stop, until `max_hits` rows (the program then stopped at the
  hit that filled them), the exit, another stop, the timeout or a `cancel` (the program
  then paused). Rows are `(hit, thread, cell...)`, a cell the value or the refusal. §5's
  "trace-collect".
* `hexdbg mcp` (`crates/hexdbg/src/mcp.rs`): an MCP server over stdio, revision 2025-11-25
  (`LATEST_PROTOCOL_VERSION` of the TypeScript SDK 1.32.2, read 2026-10-24; 2025-06-18,
  2025-03-26 and 2024-11-05 are answered in kind). JSON-RPC 2.0, newline-delimited;
  `initialize`, `ping`, `tools/list`, `tools/call`, `notifications/cancelled` (the engine's
  cancel ticket, so a trace or a func-eval ends; no response is sent for a cancelled call,
  as the specification asks). Only the `tools` capability. Seven tools: `launch`,
  `set_breakpoint`, `continue`, `snapshot`, `evaluate`, `trace`, `terminate`. No new
  dependency (serde_json was there). stdout is a duplicate of the handle, as the DAP door's
  is, so only protocol messages reach it; the program's output rides on the next tool
  answer that runs it, its tail.

**No second renderer (§5's amplification risk).** Nothing in `agent.rs` or `mcp.rs` reads
or renders a value. A snapshot is the variables tree: each frame's `Locals` node and every
row it opens go through the controller's own `variables` -- the request a client's click
sends, under the same func-eval rules (an implicit read: under `onRequest` a value that
needs a call stays an offer, shown `[lazy]` and never opened, because opening it is what
makes the call) -- and the snapshot only lays out the `Variable`s that answered. A trace's
cell is a logpoint's `{hole}`: the hole evaluation `log_point` and `log_point_with_calls`
had inline was lifted out (`hole`, `hole_with_calls`) and both logpoints and traces call
it, so a trace is evaluated, refused and rendered exactly as a logpoint is, under the
session's mode (the user's 2026-10-20 decision that a logpoint's holes follow a condition's
rule applies unchanged). The trace's line is a breakpoint like any other
(`Breakpoints::set_trace`, kept apart from the client's own per-file lists so neither
replaces the other) whose `Gate` carries `trace`, so the condition, the hit count and the
deferral of gates while a func-eval runs are the existing ones (`run_gates`). The test that
pins this is the snapshot's comparison with the tree a client builds request by request.

**A trace holds the controller** while it runs, as a func-eval does: it pumps the
controller's channel itself (`run_trace`), handing events to `handle_event` and postponing
requests until it answers. That makes `Request::Trace` one synchronous call for an
in-process host, at the price that nothing else is answered meanwhile -- hence its timeout,
and the cancel ticket.

**Measured (tests).** `engine/tests/agent.rs` on a new corpus program, `corpus/Agent` (no
scenario: neither oracle has either operation): a snapshot at depth 0, 1 and 2 opens
exactly that many levels; its text equals, byte for byte, the tree built from
`stackTrace`/`scopes`/`variables` at depths 0 and 2; budgets of 200, 300 and 450 are
honoured with the marker inside them; a trace under `never` collects six rows with the
values the source fixes and a name that does not exist as a refusal in every row, with no
stop reported; under `onRequest` a failing condition ends a trace stopped at the first hit,
a condition and `max_hits` give rows 2 and 4 and leave the program stopped at order 4, and
the next trace collects 5 and 6 to the exit. Each was switched off and failed (the budget,
the depth by one, `max_hits`, a refusal kept as a value). `hexdbg/tests/mcp.rs` drives the
release binary over its stdio from `initialize` to `terminate`, every stdout line checked
to be one JSON-RPC message. Unit tests in `agent.rs` for the budget, the row layout and the
table.

**Not done.** No `structuredContent` / `outputSchema` (the table is text, the cell values
strings); no stepping, `clear_breakpoints`, thread list or exception tools; one program per
server at a time; a trace's line must bind when the trace starts (a line in a module not
yet loaded is refused rather than left pending); a trace's rows are kept in memory, at most
10,000; characters are counted, not tokens; MCP's progress, logging, resources and tasks are
not offered. No DAP request exposes either operation, so the DAP surface is unchanged.

**Questions for the user** (each a default chosen to be easy to change, not a decision):

1. Tool names and set: `launch`, `set_breakpoint`, `continue`, `snapshot`, `evaluate`,
   `trace`, `terminate`. Add `step`, `clear_breakpoints`, `threads`, `exception_info`?
2. `launch` stops at entry unless told otherwise (DAP's default is not to), so breakpoints
   can be set before the program runs on.
3. The snapshot's text: `name: Type = value`, two spaces a level, `[+]` for members not
   shown, `[lazy]` for an offer; frames as `#n Method(...) at path:line`. Full type names
   and absolute paths cost characters -- shorten them?
4. Defaults: 3 frames, depth 1, a budget of 8,000 characters (minimum 200); at most 50
   children a node and 400 characters a value; `Raw View` and `Static members` listed, not
   opened; truncation keeps tree order (frame 0's deep rows can starve frame 1) rather than
   spreading the budget breadth-first.
5. A trace stops the program at the hit that fills `max_hits` (default 100, at most 10,000)
   rather than letting it run on; its timeout is 30 s, after which the program is paused.
6. A refused cell reads `<error: the refusal>` (a logpoint's braces would read as an
   object's `{Ns.Type}`).
7. `evaluate` over MCP is an explicit request (DAP context `repl`), so `onRequest` may run
   calls for it; a snapshot is an implicit read, like the Locals tree. Right split?
8. Should the trace also answer structured rows (`structuredContent` with an
   `outputSchema`), at the cost of the text block being JSON for older clients?

**Arguments held to the schemas (2026-10-24).** Every tool's `inputSchema` says
`additionalProperties: false`, and the server now holds a call to it: an argument the schema
does not list is a tool error naming the ones the tool takes (`mcp::unknown_argument`).
Found driving the server by hand -- a trace asked for `max_hits: 5` (the schema's name is
`maxHits`) collected the default 100 rows without a word, which is the silent misreading the
amplification paragraph of ROADMAP §5 is about. Unit test in `mcp.rs`.
