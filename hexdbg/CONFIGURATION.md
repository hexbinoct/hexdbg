# Configuring hexdbg

What a `launch.json` (or any DAP client's launch/attach request) can say to hexdbg, and how
the adapter itself is started. The names follow the C# extension's (`coreclr` /
`vsdbg`) where hexdbg has the same setting, so moving a configuration over is mostly changing
`"type"`. A setting this version does not read is named on the debug console when the session
starts (`hexdbg: 'stopAtEntyr' is not a launch setting this version reads, and is ignored`) --
not refused, because a configuration moved over from the C# extension carries settings with no
counterpart here (`requireExactSource`, `launchBrowser`), and not silently dropped, because a
typo silently ignored is a setting the user believes in and does not have
(`crates/hexdbg/src/settings.rs` holds the list; under `logging`, a key it does not read is
named the same way, `'logging.engineLogging'`). A value of the wrong shape refuses the launch
and says which, for the settings whose shape is read: `funcEval`, `funcEvalTimeoutMs`,
`console`, `sourceFileMap`, `symbolOptions`, `sourceLinkOptions`, `suppressJITOptimizations`,
`autoAttachChildProcesses`, `logging`'s three keys, every [preference setting](#preference-settings),
and the file `envFile` names. Each entry names the record that says how it behaves and why;
this page says what to write.

## Starting the adapter

```
hexdbg                         DAP over stdio -- what a client's debugAdapter spawns
hexdbg --interpreter=vscode    the same, spelled as netcoredbg's clients spell it
hexdbg --server[=PORT]         DAP over TCP on 127.0.0.1 (default port 4711), one session at a
                               time; for a client's "debugServer" or an `ssh -L` forward
hexdbg mcp                     an MCP server over stdio, for agents (experimental; DESIGN.md §11)
hexdbg --log FILE              append every DAP message in and out to FILE (also $HEXDBG_LOG)
hexdbg --version
```

dbgshim is found through `$HEXDBG_DBGSHIM`, beside the binary, or the
`Microsoft.Diagnostics.DbgShim.<rid>` NuGet package.

## `launch`

| Setting | Default | What it does |
|---|---|---|
| `program` | required | The built program: a `.dll` (run with `dotnet`) or an apphost executable. |
| `args` | `[]` | Its command-line arguments. |
| `cwd` | the adapter's | Its working directory. Without one the program inherits the adapter's working directory, which a client may not choose; the C# extension's templates set `${workspaceFolder}`. |
| `env` | `{}` | Environment variables to add or override. |
| `envFile` | none | A dotenv file of more variables, relative to `cwd`; `env` wins where both name one. `#` comments, `export `, quotes. ROADMAP §4A. |
| `console` | `internalConsole` | `integratedTerminal` / `externalTerminal`: the program runs in the client's terminal (DAP `runInTerminal`), so it can read its console. Unix; elsewhere, and with a client that cannot, the internal console, said so. ROADMAP §4A. |
| `stopAtEntry` | `false` | Stop at the program's entry point. |
| `noDebug` | `false` | Run the program without the debugger -- what the client sends for "Run Without Debugging" (Ctrl+F5). Its output is relayed and its exit reported; breakpoints and the debugging settings do not apply. With `console: integratedTerminal` the client runs it directly. |
| `justMyCode` | `true` | Step and stop only in code with symbols that is not marked non-user; exception stops follow it. |
| `enableStepFiltering` | `true` | Step over property accessors and operators instead of into them. |
| `funcEval` | `onRequest` | When code may run in the program to show a value: `never`, `onRequest` (an explicit request runs it; a watch or hover offers it), `always`. EVALUATOR.md §8 question 3. |
| `funcEvalTimeoutMs` | 5000 | How long such a call may run before it is aborted. |
| `sourceFileMap` | `{}` | `{ "<build path prefix>": "<local path prefix>" }` for a program built elsewhere (a container, a build agent). ROADMAP §4D. |
| `logging` | `{ "exceptions": true, "moduleLoad": false, "failedBreakpointConditions": false }` | Console lines for every exception thrown (`Exception thrown: 'T' in M.dll`; vsdbg's, on), every module loaded (off here, on in vsdbg: NEXT.md's question 5 of 2026-10-24, whose answer is this key) and every breakpoint condition that fails to execute (below). Each key also in the settings file. |
| `symbolOptions` | none | `searchPaths` (symbol-server URLs or folders), `searchMicrosoftSymbolServer`, `searchNuGetOrgSymbolServer`, `cachePath`: PDBs for modules that have none beside them; used with `justMyCode: false`. Off unless set. ROADMAP §4D. |
| `sourceLinkOptions` | none | `{ "<URL pattern>": { "enabled": true } }`: which SourceLink URLs a source may be fetched from when it is not on disk. Off unless set (vsdbg fetches by default: NEXT.md's question 4, whose answer is this setting). ROADMAP §4D. |
| `suppressJITOptimizations` | `false` | Compile modules whose symbols a search found for debugging, so a step can enter them. |
| `autoAttachChildProcesses` | `false` | Debug the .NET processes the program starts, each in a child session the client opens (`startDebugging`). Linux and macOS. Off by default where js-debug's is on (NEXT.md's question 11, whose answer is this setting). ROADMAP §4F. |
| the [preference settings](#preference-settings) | the recorded answers | Below. |
| `pipeTransport` | none | Read by the VS Code extension, not the adapter: run the adapter on another machine or in a container through `pipeProgram` (ssh, `docker exec`), with `pipeArgs`, `debuggerPath`, `pipeCwd`, `pipeEnv`, `quoteArgs` -- the C# extension's names. `vscode-extension/README.md`. |

## `attach`

| Setting | What it does |
|---|---|
| `processId` | The process to attach to (a number, or a numeric string). |
| `processName` | Or its name: the executable's, or under `dotnet` the assembly's; exactly one match, else refused naming them. Linux and macOS. |

`justMyCode`, `enableStepFiltering`, `funcEval`, `funcEvalTimeoutMs`, `sourceFileMap`,
`logging`, `symbolOptions`, `sourceLinkOptions`, `suppressJITOptimizations`,
`autoAttachChildProcesses`, the preference settings and `pipeTransport` apply as for a launch. A process started paused for a diagnostics
client (`DOTNET_DefaultDiagnosticPortSuspend=1`) is attached before its first line and then
resumed (Linux and macOS, ROADMAP §4F). A child process's session (`autoAttachChildProcesses`)
inherits its parent's settings, the preference settings included.

## Preference settings

Questions of taste or policy the user answered one way, each a setting so that a developer
who wants the other answer can have it (2026-11-01). **Each defaults to the answer on
record, so a configuration that sets none of them behaves exactly as before**, and difftest,
which sets none, is unchanged. Correctness questions are not settings: whether a JIT
placeholder is answered, or what a value is, has one answer, and a difftest verdict is a
judgement, not a preference. Each is read from the launch (or attach) configuration, else
from [the settings file](#the-settings-file), else its default; a value of the wrong shape
refuses the launch and says which (`funcEvalCallBudget "lots" in the launch configuration
is not a whole number of calls from 1 to 1000`). Neither vsdbg nor the C# extension has an
equivalent of any of them, so the names are hexdbg's, in the C# extension's style.

| Setting | Default | Values | What it does | Answers |
|---|---|---|---|---|
| `showCompilerGeneratedMembers` | `false` | `true`, `false` | `true`: an expanded value lists the fields the compiler named for itself (`<>1__state`, `<>2__current`, `<>4__this`, a hoisted `<i>5__1`, `CS$<>8__locals1`, a struct's primary-constructor `<factor>P`, the lambda cache `<>c`'s statics), under their own names -- the expansion before (e), word for word. A hoisted local is *not* renamed to `i` in an expansion (sharpdbg does): two loops' `<i>5__1` and `<i>5__2` would both read `i`, and the raw structure is what this asks for. Inside the method, a frame shows hoisted locals by their own names either way. What the compiler itself marks `[DebuggerBrowsable(Never)]` (an anonymous type's `<Name>i__Field`, a class's `<seed>P`) stays hidden, and an auto-property's backing field is its property. | NEXT.md 2026-10-31 decision (e): hide, as netcoredbg does |
| `throwTypeFormat` | `"declaredAndThrown"` | `"declaredAndThrown"`, `"thrown"` | The DAP `type` of a value whose evaluation threw: Visual Studio's `int {System.DivideByZeroException}` (the declared type, then the exception's, where the declared type is known), or the exception's alone, `System.DivideByZeroException`. The `result` text is the same either way. | decision (b): Visual Studio's |
| `funcEvalMakeExceptions` | `true` | `true`, `false` | `false`: no exception object is made in the program for a throw the interpreter ran alone (a getter's `throw new ...`, a division by zero it raised in the runtime's place) -- no call and no allocation, ever; the throw is answered the same and has no object to expand, as under `funcEval: never`. | decision (g): build the object where the eval policy allows a call |
| `funcEvalCallBudget` | `64` | 1 to 1000 | How many calls into the program one request (an evaluation, a listing) makes; past it, what still needs a call is offered by name, and each offer's expansion has a budget of its own. A string or a box made for a call counts as one. `graphs`' `TargetSite` listing spends 74. | question 7 (2026-10-24): 64 |
| `funcEvalBoxStructCopies` | `true` | `true`, `false` | `false`: a copy of a struct is never boxed in the program to be passed to a call -- neither a copy the evaluation holds (`Copies.Prices["tea"].Locked`, a receiver; a struct argument) nor a struct the program holds where an object is taken (`Keys[0].GetHashCode()`, `ValueType.GetHashCode`'s `this`); the call is refused, naming the setting. What the interpreter answers with the copy alone is unchanged. | question 3: a box under `always` is allowed (the step-5 escalation) |
| `enableSetElementWrites` | `true` | `true`, `false` | `false`: an element of a `SortedSet<T>` (and a `SortedDictionary`'s inner set) or a `HashSet<T>` is refused through its view, in the words the immutable sets' elements are (`'[0]' is an element of a set, which is filed by its value and cannot be set in place`): a write in place does not re-sort or re-hash it. | question 15: writable |
| `enableDebugConsoleAssignment` | `false` | `true`, `false` | `true`: one simple assignment typed in the Debug Console (`ratio = 2.5`, `numbers[0] = numbers[2] * 2`, `obj.Name = "x"`) is `setExpression`'s write -- the same request, so C#'s conversion rules and the same refusals, word for word -- answered with the value read back. Only the `repl` context (never a watch or a hover); not a compound assignment (`x += 1`), a chain (`a = b = 5`) or an assignment inside a larger expression, which are evaluated as before (and refused). By default the text is evaluated, and refused. | question 9: not routed |
| `enableWriteMemory` | `true` | `true`, `false` | `false`: `writeMemory` is withdrawn -- `initialize` offers it before any configuration exists, so the launch sends DAP's `capabilities` event with `supportsWriteMemoryRequest: false` -- and a `writeMemory` sent anyway is refused. Reading memory is unchanged. | question 2: offered, only inside a primitive value the stop has shown |
| `showRegisters` | `false` | `true`, `false` | `true`: each frame's `scopes` gain `Registers` after `Locals`, with DAP's `presentationHint: "registers"` (cpptools' hint): the general registers in hex (`rip`/`rsp`/`rbp`/`rax`... on x64, `pc`/`sp`/`fp`/`lr`/`x0`-`x28` on arm64), each with a `memoryReference` where a byte at its value reads, the flags (`eflags`/`cpsr`, expanding to their bits) and the vector registers full width (`xmm0`-`xmm15`/`v0`-`v31`). Only the frame the thread is in has all of them; a caller's set is named `Registers (partial)`, carries hexdbg's own `hexdbgPartial: true`, and lists only what an unwind restores -- the instruction pointer (its return address), the stack pointer and the ABI's callee-saved registers -- because the runtime answers the rest with whatever the callee left there (`engine/src/registers.rs`). Read-only: a `setVariable` on one is refused. No scope for an `[Async]` caller, which is not a live frame. | 2026-12-20, for hexdbg-ui's registers window: off, so no client's scopes move unless it asks |
| `logging.failedBreakpointConditions` | `false` | `true`, `false` | `true`: a breakpoint condition that fails to execute (it threw, or cannot be evaluated) is also written to the Debug Console, vsdbg's line as vscode-csharp#2683 quotes it: `The condition for a breakpoint failed to execute. The condition was '<condition>'. The error returned was '<error>'.` The breakpoint says it either way, and the stop is taken either way. | decision (a): no console line |

The recorded questions that already had a setting, and the setting that is their answer:
EVALUATOR.md §8 question 3, `funcEval` (`never`/`onRequest`/`always`); and of NEXT.md's
questions of 2026-10-24, question 4 `sourceLinkOptions` (off unless set), question 5
`logging.moduleLoad` (off), question 11 `autoAttachChildProcesses` (off).

## The settings file

`funcEval`, `funcEvalTimeoutMs`, `logging` and the preference settings can also be set once
per user -- the place for a developer's own preferences, where a `launch.json` is often the
team's -- in JSON, at `$HEXDBG_SETTINGS`, else `%APPDATA%\hexdbg\settings.json` on Windows,
else `$XDG_CONFIG_HOME/hexdbg/settings.json` or `~/.config/hexdbg/settings.json`:

```json
{ "funcEval": "onRequest", "funcEvalTimeoutMs": 5000, "showCompilerGeneratedMembers": true, "logging": { "failedBreakpointConditions": true } }
```

A launch configuration's value wins, key by key (`logging`'s keys one by one). A key the file
does not know, at the top or under `logging`, refuses the launch naming it, as does a value of
the wrong shape. `hexdbg mcp` sessions read the file's preference settings too.

## In the Debug Console and watches

C# expressions, evaluated by hexdbg's own interpreter without running code in the program
where it can, under `funcEval`'s rules where it cannot (EVALUATOR.md). Visual Studio's format
specifiers after a comma: `, h` (hex), `, d` (decimal), `, nq` (a string without quotes);
DAP's `format.hex` from the client's hex toggle. `$exception` at an exception stop and
`$returnValue` after a step out name what they say.
