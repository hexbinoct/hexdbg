# vscode-smoke

The real VS Code debug client, driven against `hexdbg/target/release/hexdbg.exe`. It answers a
question `difftest` cannot: `difftest` speaks DAP through its own client, in the order it
chooses, and VS Code sends a different sequence with different arguments (its own
`initialize` capabilities, a lowercase drive letter in `program`, a default
`user-unhandled` exception filter, `threads`/`stackTrace` from the UI on every stop,
`exceptionInfo` before anyone asks, `disconnect` with `terminateDebuggee: false`). This
proves the adapter holds up against the client most users will use.

**It is not the Phase 8 extension** (`ROADMAP.md` §7). It is a test fixture: an extension
with no packaging, run only through `@vscode/test-electron`, with a throwaway profile.

## Run

```
cd hexdbg && cargo build --release        # the test runs whatever is there
cd ../vscode-smoke
npm install                               # once
npm test                                  # builds both debuggees, then runs VS Code
```

`npm test` downloads a portable VS Code (1.138.0 by default) into `.vscode-test/` the first
time and opens its window for about a minute. **It never starts the installed VS Code**, which
matters: on 2026-09-24 the installed copy refused to launch with "Code is currently being
updated" because its updater held a mutex, and a portable build has no updater.
`HEXDBG_SMOKE_CODE=path/to/Code.exe` runs a specific build instead;
`HEXDBG_SMOKE_VERSION` picks another download. `HEXDBG_SMOKE_ADAPTER=path/to/hexdbg` runs another build than `target/release` -- one in a target directory of its own, while a difftest run holds the release binary. `HEXDBG_SMOKE_ONLY=children,terminal` runs
only the named sessions (the names `run()` in `test/suite.js` gives them), for working on one;
a merge runs them all.

On macOS and Linux the adapter is `target/release/hexdbg` (no `.exe`; `extension.js` picks
by platform), and the portable build needs `@vscode/test-electron` 3.x: VS Code 1.110+
renamed the macOS executable from `Contents/MacOS/Electron` to `Code`, and 2.x still
spawns the old name (`spawn .../Electron ENOENT`, measured 2026-09-25 on the first Mac
run). 3.x wants Node 22.

The result is the exit code, one line on the console (`[hexdbg smoke] 97/97 checks
passed`), and three files in `out/`:

- `report.json`: every check with its evidence, every response with `success: false`, any
  request never answered, any reply slower than a second, and the whole request/event
  sequence with timestamps.
- `traffic.json`: every DAP message in both directions, as VS Code's tracker saw it.
- `hexdbg.log`: the adapter's own log (`--log`).

## What it checks

**Session 1, `difftest/corpus/Linq`**: a breakpoint set through the editor API on the last
line of a multi-line statement stops on its first line, with the right source path and
`Main` on top; locals are listed and `people` (a `List<Person>`) expands to its elements;
`evaluate` answers in the `watch`, `hover` and `repl` contexts (a local, `nums.Count`,
`people[1].Name`, arithmetic, `nums.Last(n => n > 4)` and the lambdas over objects); a Debug
Console `people.Exists(p => p.Name.StartsWith("B"))` answers `true` (since func-eval's step 5,
2026-10-20: the literal `"B"` is made in the program for the call that takes it -- until then
this was the session's refusal); an expression with no value (`p => p.Age`) fails with a message
rather than a crash; `next` moves past the statement, and Locals then lists what its calls
returned first (2026-10-24): `$returnValue` (the line's string) and a `<Type>.<Method>
returned` row per call; `continue` runs to `exited`/`terminated`.

**Session 2, `debuggee/`** (this folder's own program, one straight road past every stop):
a conditional breakpoint (`i == 3`) stops once, with `i` and `total` right;
`breakpointLocations` answers a line, a range over a loop body (one location per line,
the `{` included, since Roslyn gives it a point) and nothing past the end of the file; a
hit-count breakpoint (`% 2`) in a six-iteration loop stops at 2, 4 and 6; a logpoint on
the line above it writes six `console` output events, one per iteration, each with the
values rendered at that hit, a refused expression rendered as its refusal in braces,
`{{ }}` as braces, and the source and line it was written from, and never stops; a
breakpoint changed while stopped is re-sent by VS Code and hit; `stepIn` lands in the
callee and `stepOut` returns; the `all` exception filter stops on an exception the program
catches and `exceptionInfo` names it; `pause` stops a thread spinning in a loop, the loop's
frame is on the stack, `setVariable` writes its local, and the program exits with code 0
having printed what proves the write took.

**Session 3, `debuggee/` run with `more`** (2026-09-28): a function breakpoint set as a
`vscode.FunctionBreakpoint` (VS Code sends `setFunctionBreakpoints`) stops in `Describe`, on
the method's first sequence point -- its `{` in a Debug build; `setExpression` there moves the
parameter from 7 to 8, the read-back says 8 and the program prints `n=8`; two threads released
by one `Barrier` onto one breakpoint stop **twice, once per thread**, each with its own `k`,
and the thread list names both workers; `next` over an `await` lands on the line after it in
`More`; there (2026-10-24, ROADMAP §4E) `More` has resumed on a pool thread and its awaiting
caller `Awaiting` is on no stack: the last frame is `[Async] Smoke.Program.Awaiting()` on its
`await More()` line, its locals are its state machine's (`caller = "awaiting"`), `evaluate`
reads them, and VS Code's own fetch of the frames below the top (`startFrame` 1) lists it; and
a restart through `workbench.action.debug.restart` -- which VS Code emulates, as
hexdbg does not advertise `supportsRestartRequest`: `terminate` with `restart: true`, then a
fresh `initialize` and `launch` on the same `DebugSession` object -- stops in `Describe` again
and runs to exit code 0 printing `n=7`.

**Session 4, `debuggee/` run with `attach`**: the test starts the program itself (with
`DOTNET_ROOT`'s `dotnet`), attaches by `processId`, stops on a breakpoint the program reaches
once `Debugger.IsAttached` turns true, continues, and sees it exit 0 having printed
`attached True`.

**Session 5, `difftest/corpus/FuncEval` with `funcEval: "onRequest"`** (2026-10-19): the
func-eval setting through VS Code's client (EVALUATOR.md §8 question 3). A watch on a static
whose type initializer has not run comes back as a lazy node (`presentationHint.lazy`, a
`variablesReference`) and the program prints nothing; `variables` on the node answers `42` and
the initializer's line appears; a `repl` evaluation runs one directly; a `Static members` row
that needs its initializer is lazy in the tree and answers when expanded; the program runs to
its end with each initializer run once and the object made to force it never finalized. The
launch attributes `funcEval` and `funcEvalTimeoutMs` are declared in `package.json`. 88 checks.
Since the second slice (§8 question 10, 2026-10-19) the session also watches `Calls.Abs(-7)`, a
P/Invoke the interpreter cannot run: a lazy node naming the call, whose expansion makes it in
the program and answers `7`. 90 checks. Since step 3 (escalation, 2026-10-19) it also watches
`Escalation.Outer(holder)`, which stops at a lock the interpreter will not take alone: the lazy
node names the outermost enclosing call that takes only program values -- `Escalation.Outer`,
the call the watch named, since 2026-12-10 (outermost escalation; until then the nearest,
`Escalation.Locked`) -- and the expansion makes it and answers `40`. 92 checks.
Since step 4 (rendering, 2026-10-20) it also lists `Rendering.Sample` in a watch (a Debug
Console evaluation runs its type's initializer first): a `ToString` override the interpreter
answers alone shows as `{plain one}`; one behind a lock is a lazy row naming
`FuncEval.Locked.ToString`, whose expansion makes it (`{locked 3}`); a `[DebuggerTypeProxy]`
object lists its raw members and a lazy `Proxy View` row, whose expansion makes the proxy and
lists its member `Doubled` (10). 97 checks. Since step 5 (writes, 2026-10-20) it also sets
values the way the editor does, under `onRequest` (a set is the user's own request): a
`setExpression` of a string literal on `Writes.Sample.Text` (the string made in the program,
the response its read-back), and a `setVariable` on the `Name` row of `Writes.Sample` -- a
property whose setter prefixes `set ` -- answering `"set vs"`, which a watch then reads back.
101 checks. Since the user's decision on breakpoint conditions (2026-10-20: a condition is the
user's own request, so under `onRequest` it may make calls) it also sets two conditional
breakpoints whose conditions make a P/Invoke, `Calls.Abs(-7) == 7` and `== 8`: the first
stops on its line with nothing said on the breakpoint (the condition was read, not refused),
the second lets the program run to its end. 104 checks.

**Session 6, `difftest/corpus/Embedded`** (2026-10-24): modules, loaded sources and a source
served from the PDB. The program is built with every source embedded and its directory mapped
to `/_/Embedded`, a path that exists nowhere. `initialize` advertises `supportsModulesRequest`
and `supportsLoadedSourcesRequest`; a function breakpoint stops in `Helper.Sum`, both frames
carry a `sourceReference`, and **VS Code itself** sends `source` by the top frame's reference
and shows the answer in a `debug:` editor, text equal to `Helper.cs`; `source` by the other
frame's reference is `Program.cs`; `loadedSources` lists both with the frames' references,
once each, each also announced in a `loadedSource` event; `modules` gives the program its
symbols, its PDB path and `isOptimized: false`, CoreLib none and `true`, pages by
`startModule`/`moduleCount`, and names the ids the `module` events did. VS Code has no Modules
view (its client drops `module` events) and did not open the Loaded Scripts view, so `modules`
and `loadedSources` are asked through `customRequest`, as a client extension would. 117 checks.

**Session 7, `difftest/corpus/Goto`** (2026-10-24, set next statement): `initialize`
advertises `supportsGotoTargetsRequest`; with the cursor inside `value += 1;` VS Code's own
"Jump to Cursor" (`debug.jumpToCursor`) sends `gotoTargets` with the cursor's line and column
and then `goto` for the focused frame's thread; the `goto` response precedes a `stopped` with
reason `goto` on the same thread, the top frame is on the line jumped to and `value` reads 1
(the `value = 100` jumped over never ran, and the program prints `skipped=2`); `gotoTargets`
on a one-line `for` header with its braced body lists its six statements by their text; and a
`goto` from a `try` into its `catch` is refused with `CORDBG_E_CANT_SET_IP_INTO_CATCH` named.
133 checks with the others (2026-10-24, merged).

**Session 8, `difftest/corpus/Memory`** (2026-10-24, `readMemory` / `writeMemory`):
VS Code's `initialize` says `supportsMemoryReferences` and ours advertises both requests; a
local `int[]` carries a `0x...` `memoryReference`, null none, and a watch on the array answers
the same reference. The reads and the write go through **VS Code's own `vscode-debug-memory`
file system** -- what "View Binary Data" opens in a hex editor, which this profile does not
install -- so VS Code itself sends `readMemory`/`writeMemory` and decodes the answers: the
array's elements read `01 00 00 00 02 00 00 00 03 00 00 00`, the string `"hi"` reads as UTF-16
`68 00 69 00`, and (through `customRequest`, since the file system takes no negative offset)
the 8 bytes before the elements are the length 3. A write of `09 00 00 00` through the
`[1]` element's own reference is answered with `bytesWritten: 4`, followed by `invalidated`,
and `numbers[1]` then reads 9; a write into the string's characters is refused with the
reason (`immutable`); the program prints `numbers=1,9,3`. Ranges start at 0: 1.138's provider
appears, read from its bundle and not measured, to add a sub-range's start twice. 151 checks
with the others.

**Session 9, `difftest/corpus/Goto` under `sourceFileMap`** (2026-10-24): the corpus's
`Program.cs` copied to a fresh temporary directory, the corpus folder mapped onto it in the
launch configuration; the breakpoint VS Code sets in the copy binds and is hit, the frame names
the copy, and VS Code opens the copy for the stop.

**Session 10, `difftest/corpus/Terminal` with `console: "integratedTerminal"`** (2026-10-24):
the adapter sends `runInTerminal` (kind `integrated`, this binary's `--launch-held` launcher in
front of the program), the launch succeeds once the launcher calls back, the test types `smoke`
into the new terminal, the breakpoint after the program's `Console.ReadLine()` stops with
`name` reading `"smoke"`, and the program's output went to the terminal, not the Debug Console.
With sessions 8 and 9, merged: see the run recorded in NEXT.md.

**Session 11, `difftest/corpus/Goto`, an inline breakpoint** (2026-10-24): a
`SourceBreakpoint` set through the editor API at the column of `n * 2` in
`new[] { count }.Select(n => n * 2).Sum()` -- what Shift+F9 sets -- goes out with that `column`,
binds at it, and the stop is inside the lambda with `n` in scope; `breakpointLocations` for the
line offers the statement and the lambda body.

**Session 12, `difftest/corpus/SourceLinked`** (2026-10-24, SourceLink): the program's PDB
links `/_/SourceLinked/*`, a path that exists nowhere, to `http://127.0.0.1:28461/...`, and
the session runs that server itself (Node's `http`), so nothing leaves the machine. The launch
allows the URL in `sourceLinkOptions` and caches in a fresh temporary `symbolOptions.cachePath`.
A function breakpoint stops in `Helper.Sum`; both frames carry a `sourceReference`; the server
had been asked nothing before the stop; **VS Code itself** sends `source` by the top frame's
reference and shows the answer in a `debug:` editor, text equal to `Helper.cs`; the server was
asked for it once and the copy is in the cache; `source` for `Unpublished.cs`, which the server
does not have, is refused with its `HTTP 404`. 146 checks with the others (10 here).

**What the smoke found the same day (2026-10-24, linux-x64, a loaded box):** two runs in a row
failed three sessions each (`more`, `attach`, `embedded` or `sourcelink`), always the same
way: the adapter exited 0 some 40 ms after answering `launch`, the debuggee left running, and
`setExceptionBreakpoints` never reached its log. Since DAP `cancel` (`76b0e8c`) requests are
read on their own thread, and a launch points the process's stdin and stdout at the debuggee's
pipes for the length of the create call (`StdioSwap`); a read in that window -- VS Code sends
two requests right behind `launch` -- came from the debuggee's stdin pipe and hit its EOF.
Fixed in `dap.rs` (`dap_channel`): the adapter reads and writes private duplicates of the two
handles, taken at start and never swapped (nor inherited). The next run: 146/146. Windows uses
the same std API (`AsHandle::try_clone_to_owned`) and is not yet run there.

**Session 13, `difftest/corpus/Disasm`** (2026-10-24, `disassemble`, stepping granularity,
instruction breakpoints): `initialize` advertises the three capabilities and the top frame
carries an `instructionPointerReference`. **VS Code's own "Open Disassembly View"**
(`debug.action.openDisassemblyView`) then sends `disassemble` itself -- measured: around the
reference with `instructionOffset: -200, instructionCount: 400`, then pages of 50 and 100 as
the view settles -- and the answer has exactly the rows asked for, the row at the IP on the
breakpoint's line in `Program.cs`, the loop's call ending `; Disasm.Program.Add(int a, int b)`,
and `??` rows marked `invalid`, one per byte, before the method. `workbench.action.debug.stepOver`
with the view open sends `next` with `granularity: "instruction"` (VS Code chooses that itself),
and the IP moves to the next row. An instruction breakpoint at the call, mid-line, set through
`customRequest` (the view's gutter calls an internal service), is verified and stops with reason
`instruction breakpoint` at the call. The program prints `total=9`. 180 checks with the others.
VS Code sends `setInstructionBreakpoints` with an empty list at every session's configuration.

**Session 14, `difftest/corpus/Children`** (2026-10-24, `autoAttachChildProcesses`): `Parent`
starts `dotnet Child.dll` and waits. A breakpoint on the first statement of the child's `Main`
is set through the editor API before the launch. VS Code's `initialize` says
`supportsStartDebuggingRequest`; the adapter sends `startDebugging` -- an `attach` named
`Child (<pid>)` with the child's pid, the parent's `justMyCode` and `autoAttachChildProcesses`,
and the hold's rendezvous (the child was caught at its runtime's startup) -- and **VS Code
itself** answers it by opening a session whose `parentSession` is the parent's, with a second
adapter process, which attaches by that pid. The child stops at the breakpoint on its own
`Main`'s first line, `args.Length` reads 1 there, and nothing of the child has been printed;
continued, the child's session sees it exit and the parent's prints and exits with the child's
code, 7. The tracker now records each message's session (`sid` in `traffic.json`), since one
run holds two adapters at once. With the watcher switched off the session fails waiting for
`startDebugging`.

**Session 15, `difftest/corpus/Terminal` run without debugging** (2026-10-25, `noDebug`):
started with VS Code's own `{ noDebug: true }` option, as Ctrl+F5 starts it, with a breakpoint
on a line the program runs. The launch carries `noDebug: true`; the program runs past the
breakpoint (no `stopped`), its output arrives as `stdout` output events, its exit code (14) is
reported, and the session ends. The configuration also carries `stopAtEntyr`, which the console
names as a setting the adapter does not read; VS Code's own keys (`__sessionId`, `name`,
`type`) are not named. Before the fix the launch was debugged and stopped at the breakpoint.

**Session 16, `difftest/corpus/Stepping` at `call_lambda`** (2026-10-25, value locations): the
local `twice` (a `Func<int, int>` holding `v => v * 2`) carries `valueLocationReference`, `total`
(an `int`) none, and the `locations` request VS Code sends when the link is clicked answers the
lambda's line at its body's column, with the source path.

**Session 17, `difftest/corpus/Memory` with `enableWriteMemory: false`** (2026-11-02, a
preference away from its default; the smoke covered the nine settings' defaults only): the
launch withdraws `writeMemory` with DAP's `capabilities` event, `readMemory` still reads the
array's elements, a `writeMemory` sent anyway is refused naming the setting, and the program's
output shows its memory as it was.

**What the two new sessions found on their first run (2026-09-28, Mac):** two threads hitting
one breakpoint at one synchronisation point were reported as **one** stop. The engine held a
stop while the runtime said callbacks were queued -- meant for a step and a breakpoint on the
*same* thread -- but asked about every thread, and merged the two workers' hits by rank, a
tie, so the second was lost. Fixed in `session.rs` (per-thread `HasQueuedCallbacks`, and a
different thread's stop deferred to the next `continue`); measured before and after with a
DAP script and `HEXDBG_TRACE`, which now logs every held, deferred and reported stop.

**Not checked yet**: how things *look* (hover and variables rendering are only read back as
strings), attach by process name, and a step through an `async` method that the runtime
resumes on another thread. `stackTrace` for the thread that has just continued from a
breakpoint, asked by VS Code at the moment another thread's queued stop is delivered, answers
`EnumerateChains failed: 0x8013132D` (the runtime will not walk a thread mid-continue; seen
in one run of three, so it is timing); the UI copes, and no check depends on it.

## Adding a check

Add it to `test/suite.js`: `check(name, ok, detail)` records instead of throwing, so one run
reports every failure. Find lines in a debuggee by a `// SMOKE:` marker rather than by
number. **The debuggee folder is `debuggee/`, not `target/`**: the repo root ignores every
`target/` (Cargo's output), and a `target/` here would silently never be committed.

**Restart, 2026-10-24.** hexdbg now advertises `supportsRestartRequest`, so session 3's restart
is VS Code's `restart` request, not its emulation (terminate, a new adapter, a new launch): the
check is that VS Code sends `restart` and no `terminated` ends the session, and the program stops
at the function breakpoint again.
