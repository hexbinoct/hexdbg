# Configuring hexdbg

What a `launch.json` (or any DAP client's launch/attach request) can say to hexdbg, and how
the adapter itself is started. The names follow the C# extension's (`coreclr` /
`vsdbg`) where hexdbg has the same setting, so moving a configuration over is mostly changing
`"type"`. A setting this version does not read is named on the debug console when the session
starts (`hexdbg: 'stopAtEntyr' is not a launch setting this version reads, and is ignored`) --
not refused, because a configuration moved over from the C# extension carries settings with no
counterpart here (`requireExactSource`, `launchBrowser`), and not silently dropped, because a
typo silently ignored is a setting the user believes in and does not have
(`crates/hexdbg/src/settings.rs` holds the list). A value of the wrong shape refuses the launch
and says which, for the settings whose shape is read: `funcEval`, `funcEvalTimeoutMs`,
`console`, `sourceFileMap`, `symbolOptions`, `sourceLinkOptions`, `suppressJITOptimizations`,
`autoAttachChildProcesses`, and the file `envFile` names. Each entry names the record that says how it behaves and why; this page says what
to write.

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
| `logging` | `{ "exceptions": true, "moduleLoad": false }` | Console lines for every exception thrown (`Exception thrown: 'T' in M.dll`) and every module loaded. |
| `symbolOptions` | none | `searchPaths` (symbol-server URLs or folders), `searchMicrosoftSymbolServer`, `searchNuGetOrgSymbolServer`, `cachePath`: PDBs for modules that have none beside them; used with `justMyCode: false`. Off unless set. ROADMAP §4D. |
| `sourceLinkOptions` | none | `{ "<URL pattern>": { "enabled": true } }`: which SourceLink URLs a source may be fetched from when it is not on disk. Off unless set. ROADMAP §4D. |
| `suppressJITOptimizations` | `false` | Compile modules whose symbols a search found for debugging, so a step can enter them. |
| `autoAttachChildProcesses` | `false` | Debug the .NET processes the program starts, each in a child session the client opens (`startDebugging`). Linux and macOS. ROADMAP §4F. |
| `pipeTransport` | none | Read by the VS Code extension, not the adapter: run the adapter on another machine or in a container through `pipeProgram` (ssh, `docker exec`), with `pipeArgs`, `debuggerPath`, `pipeCwd`, `pipeEnv`, `quoteArgs` -- the C# extension's names. `vscode-extension/README.md`. |

## `attach`

| Setting | What it does |
|---|---|
| `processId` | The process to attach to (a number, or a numeric string). |
| `processName` | Or its name: the executable's, or under `dotnet` the assembly's; exactly one match, else refused naming them. Linux and macOS. |

`justMyCode`, `enableStepFiltering`, `funcEval`, `funcEvalTimeoutMs`, `sourceFileMap`,
`logging`, `symbolOptions`, `sourceLinkOptions`, `suppressJITOptimizations`,
`autoAttachChildProcesses` and `pipeTransport` apply as for a launch. A process started paused for a diagnostics
client (`DOTNET_DefaultDiagnosticPortSuspend=1`) is attached before its first line and then
resumed (Linux and macOS, ROADMAP §4F).

## The settings file

`funcEval` and `funcEvalTimeoutMs` can also be set once per user, in JSON, at
`$HEXDBG_SETTINGS`, else `%APPDATA%\hexdbg\settings.json` on Windows, else
`$XDG_CONFIG_HOME/hexdbg/settings.json` or `~/.config/hexdbg/settings.json`:

```json
{ "funcEval": "onRequest", "funcEvalTimeoutMs": 5000 }
```

A launch configuration's value wins, key by key.

## In the Debug Console and watches

C# expressions, evaluated by hexdbg's own interpreter without running code in the program
where it can, under `funcEval`'s rules where it cannot (EVALUATOR.md). Visual Studio's format
specifiers after a comma: `, h` (hex), `, d` (decimal), `, nq` (a string without quotes);
DAP's `format.hex` from the client's hex toggle. `$exception` at an exception stop and
`$returnValue` after a step out name what they say.
