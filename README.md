# hexdbg

**An open-source debugger for .NET, written in Rust.** hexdbg is a Debug Adapter Protocol
(DAP) adapter built directly on the runtime's ICorDebug API, with its own C# expression
evaluator. It debugs .NET 9 and .NET 10 programs on Windows x64, Linux x64 and arm64, and
macOS arm64. You can drive it from VS Code and the editors that install from Open VSX, from
any other DAP client, from AI agents over MCP, or from its own debugger window,
[hexdbg-ui](https://github.com/hexbinoct/hexdbg-ui).

> **Status: pre-release, under active development.** The first pre-release,
> [v0.1.0](https://github.com/hexbinoct/hexdbg/releases/tag/v0.1.0), has the VS Code extension
> and an archive for other editors for each platform. It is not on a marketplace yet, and the
> binaries are not signed.

## What it does

- **Breakpoints:** line breakpoints (verified from the PDB before the program starts) and
  inline breakpoints. Conditions, hit counts and logpoints. Function, exception (all or
  user-unhandled, filtered by type) and instruction breakpoints.
- **Stepping:** step over, into and out, including through `async`/`await` (the step lands
  where the method resumes, on whatever thread), iterators and lambdas. Also Step Into
  Target, set next statement, Restart Frame, restart, pause, and instruction stepping.
  Just My Code is on by default.
- **Stacks and threads:** call stacks with `[Async]` frames for the methods awaiting the one
  you stopped in. Modules, loaded sources, embedded and SourceLink sources, and
  symbol servers.
- **Values:** locals, arguments, statics and `$exception`. `[DebuggerDisplay]`,
  `[DebuggerBrowsable]` and `[DebuggerTypeProxy]`. Views of the BCL collections, built
  without running program code. Hex display, editing values, and "Add to Watch" on any row.
- **Expressions:** hexdbg parses and binds C# itself and runs the program's getters and
  methods (LINQ chains and lambdas included) in an IL interpreter over the program's memory.
  Most watches, hovers and conditions are answered without running any code in the
  debuggee. When something does need the program to run, the `funcEval` setting decides.
- **Low level:** disassembly of the JIT's code, read and write memory, and machine registers
  as a DAP `Registers` scope (`showRegisters`).
- **Launch and attach:** launch, Run Without Debugging, or the program in the editor's
  terminal. Attach by pid or by name, including a process paused at startup. Child
  processes, `envFile` and `sourceFileMap`. Remote debugging over `pipeTransport` (ssh,
  `docker exec`) or DAP over TCP (`--server`).
- **For agents (experimental):** `hexdbg mcp` is an MCP server with launch, breakpoints, a
  token-budgeted snapshot of the stack and locals, evaluate, and a trace that collects a
  line's hits without stopping.

[hexdbg/FEATURES.md](hexdbg/FEATURES.md) is the full list, with every limit stated next to
the feature it limits. Not there yet:
- hot reload;
- dump debugging;
- mixed native and managed debugging;
- data breakpoints;
- .NET Framework and Mono;
- 32-bit.

## How it compares

hexdbg is measured against the two other open-source .NET debuggers, Samsung's
[netcoredbg](https://github.com/Samsung/netcoredbg) and
[sharpdbg](https://github.com/MattParkerDev/sharpdbg). On the same programs and machine,
launch to first stop took 34 ms for hexdbg, 107 ms for netcoredbg and 313 ms for sharpdbg
(linux-x64, 2026-12-10). [hexdbg/COMPARISON.md](hexdbg/COMPARISON.md) has the method and the
rest of the numbers. That page also measures behaviour on the test corpus and on a real
ASP.NET Core application (Jellyfin).

## Getting started

### VS Code (and VSCodium, Cursor, Windsurf, Kiro)

1. Download the `.vsix` for your machine from the
   [Releases page](https://github.com/hexbinoct/hexdbg/releases):
   `hexdbg-darwin-arm64.vsix` (macOS, Apple Silicon), `hexdbg-linux-x64.vsix`,
   `hexdbg-linux-arm64.vsix` or `hexdbg-win32-x64.vsix`.
2. In the Extensions view, open the `...` menu, choose **Install from VSIX...** and pick the
   file (or run `code --install-extension` with the file).
3. Open a folder containing a .NET project and press **F5**.

The extension carries the debugger and **dbgshim**, the runtime's debugging library, so you
need only the .NET SDK your project uses. F5 builds the project and starts debugging it, with
no `launch.json` needed; Ctrl+F5 runs it without the debugger. If VS Code asks which debugger
to use (it can when Microsoft's C# extension is also installed), choose **hexdbg**. "Add
Configuration..." writes a `launch.json` with launch and attach entries.
[vscode-extension/README.md](vscode-extension/README.md) covers attaching, remote machines and
containers.

### Building from source

For a platform the release does not cover, or to work on hexdbg. **You need:**
- [Rust](https://rustup.rs). On Windows, rustup also asks for the Visual Studio C++ Build
  Tools. On Linux you need a C compiler (`build-essential`, or your distribution's `gcc`).
- The [.NET 10 SDK](https://dotnet.microsoft.com/download). Add the .NET 9 runtime as well to
  debug `net9.0` programs.
- [Node.js](https://nodejs.org) 20 or later.
- Python 3.
- Git.

macOS and Linux:

```
git clone https://github.com/hexbinoct/hexdbg
cd hexdbg/hexdbg && cargo build --release
cd ../vscode-extension && npm install && npm run package
code --install-extension hexdbg-*.vsix
```

Windows (PowerShell):

```
git clone https://github.com/hexbinoct/hexdbg
cd hexdbg\hexdbg; cargo build --release
cd ..\vscode-extension; npm install; npm run package
code --install-extension (Get-Item hexdbg-*.vsix).FullName
```

`npm run package` builds the `.vsix` for your platform, with the debugger you just built and
dbgshim, which it downloads from nuget.org on first use (`tools/get_dbgshim.py`). If `code`
is not on your PATH (on macOS, run "Shell Command: Install 'code' command in PATH" from VS
Code's command palette), use "Install from VSIX..." as above.

### Other ways to use it

- **Any other DAP client** (nvim-dap, Helix, Emacs dap-mode, and others): the release's
  `hexdbg-<version>-<rid>` archive holds the adapter, dbgshim and the licence notices
  (`python tools/package_release.py` makes one from a source build). The client runs
  `hexdbg --interpreter=vscode`.
- **Agents:** run `hexdbg mcp` as an MCP server over stdio.

Every launch and attach setting is in [hexdbg/CONFIGURATION.md](hexdbg/CONFIGURATION.md). The
names follow the C# extension's where hexdbg has the same setting, so moving an existing
configuration over is mostly a matter of changing `"type"`.

## How it is tested

- **Differential testing** ([difftest/](difftest/README.md)). Every scenario runs on hexdbg,
  netcoredbg and sharpdbg, and their DAP answers are diffed. Every disagreement gets a
  recorded, per-case judgement: correct, a gap in one debugger, or a known race. The 46
  scenarios run on Windows x64, macOS arm64, Linux x64 and Linux arm64, and the captures are
  diffed across platforms too.
- **The real editor** ([vscode-smoke/](vscode-smoke/README.md)). A portable VS Code drives
  the release build through the sessions a user runs (breakpoints, stepping, watches,
  exceptions, attach, restart, and more) and checks the DAP messages it exchanges.
- **The engine's own tests** (`cargo test`): unit tests plus live tests against small
  programs. The C# expression parser is also diffed against Roslyn.

## Documentation

| Document | What it covers |
|---|---|
| [hexdbg/FEATURES.md](hexdbg/FEATURES.md) | What works, and its limits. |
| [hexdbg/CONFIGURATION.md](hexdbg/CONFIGURATION.md) | Every launch and attach setting, and how the adapter is started. |
| [hexdbg/COMPARISON.md](hexdbg/COMPARISON.md) | Measured against netcoredbg and sharpdbg. |
| [hexdbg/DESIGN.md](hexdbg/DESIGN.md) | The engine's design decisions. |
| [hexdbg/EVALUATOR.md](hexdbg/EVALUATOR.md) | The expression evaluator: its design and decisions. |
| [WHY-RUST.md](WHY-RUST.md) | Why the engine is Rust, the measurements behind that, and what would reverse it. |
| [ROADMAP.md](ROADMAP.md) | The plan, phase by phase. |
| [difftest/README.md](difftest/README.md) | The differential harness. |

## Repository layout

| Path | What it is |
|---|---|
| `hexdbg/` | The debugger, a Cargo workspace. `icordebug` holds the ICorDebug bindings (generated from the runtime's IDL), dbgshim and the callbacks. `ppdb` reads portable PDBs. `csharp-expr` parses C# expressions. `cil` is the IL interpreter. `engine` is the debugger itself, and `hexdbg` is the binary (DAP and MCP). |
| `difftest/` | The differential test harness, its scenarios, the corpus of debuggee programs, and the recorded judgements. |
| `vscode-extension/` | The VS Code / Open VSX extension (`hexdbg` debug type). |
| `vscode-smoke/` | The VS Code integration test. |
| `tools/` | Build, test and measurement utilities ([tools/README.md](tools/README.md)). |
| `spike-s0/` | The measured C#-versus-Rust spike behind [WHY-RUST.md](WHY-RUST.md). |
| `wip/` | Patches parked for a decision, each with a README. |

## Developing

Several things are fetched rather than committed. A fresh checkout needs these before the
test harness runs:

```
python tools/get_dbgshim.py        # the runtime's debugger shim, which hexdbg loads
python tools/get_netcoredbg.py     # the first comparison debugger, for this host
python tools/get_sharpdbg.py       # the second; built from source, needs a .NET 11 SDK too
python tools/fetch_idl.py          # the ICorDebug headers, for the binding generator
python tools/get_runtime_src.py    # CoreLib and coreclr/debug source, for reading
```

The root `global.json` keeps the test programs on a .NET 10 SDK even when .NET 11 is
installed; keep it. Then:

```
cd hexdbg && cargo build --release && cargo test --release
cd ../difftest && python -m difftest.run scenarios/*.json scenarios/ported/*.json
python tests/test_diffing.py       # the harness's own negative controls
cd ../vscode-smoke && npm install && npm test
```

Build `--release` before running difftest: the harness runs the release binary, and an old
one diffs code that is no longer there.

## License

Licensed under either of

- the Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE), or
  <http://www.apache.org/licenses/LICENSE-2.0>), or
- the MIT License ([LICENSE-MIT](LICENSE-MIT), or <http://opensource.org/licenses/MIT>)

at your option. The test programs under `difftest/corpus/ported/` come from netcoredbg's test
suite (MIT, Samsung) and keep their notice (`difftest/corpus/ported/NOTICE.md`). The
comparison debuggers and the .NET runtime sources are downloaded, never committed, and each
keeps its own licence.

Unless you explicitly state otherwise, any contribution intentionally submitted for
inclusion in this work by you, as defined in the Apache-2.0 license, shall be dual licensed
as above, without any additional terms or conditions.
