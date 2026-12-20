# hexdbg for VS Code

The `hexdbg` debug type: an open-source .NET debugger for VS Code and the editors that install
from Open VSX (VSCodium, Cursor, Windsurf, Kiro), on Linux, macOS and Windows. The adapter
(`hexdbg/`) is the debugger; this extension finds it, starts it, and gives `launch.json` its
schema. This is ROADMAP.md Phase 8's extension, first cut (2026-10-25); `vscode-smoke/` is the
separate test fixture that drives the adapter through VS Code and is not shipped.

## Using it

- **F5 with no launch.json** in a folder with one project (at the top or one level down):
  the project is built (`dotnet build`, in a terminal) and its program debugged. The program's
  path comes from MSBuild (`dotnet msbuild -getProperty:TargetPath`), so `Directory.Build.props`,
  `AssemblyName` and `OutputPath` count; with several target frameworks the first is used.
  Ctrl+F5 runs it without the debugger.
- **Build before debugging**: the task `hexdbg: build` (`dotnet build` of the folder's project,
  Debug, its first target framework) is provided with no tasks.json, so `"preLaunchTask":
  "hexdbg: build"` works as is. "create a launch.json file" writes the folder's project with it;
  a tasks.json entry `{ "type": "hexdbg", "task": "build", "project": "src/App.csproj" }` names
  another project.
- **launch.json**: "Add Configuration..." offers `hexdbg: launch` and `hexdbg: attach`; every
  setting the adapter reads is in the schema, with its description. The settings, their
  defaults and what each does: `hexdbg/CONFIGURATION.md`. A setting the adapter does not read
  is named on the Debug Console when the session starts.
- **Attach**: `"processId": "${command:pickProcess}"` opens a pick list of processes, .NET
  ones first; or `processName`.
- **Another machine or a container** (`pipeTransport`, the C# extension's setting): the
  extension starts `pipeProgram pipeArgs... debuggerPath --interpreter=vscode` and speaks DAP over
  its stdin/stdout, so the debugger runs where the program does, e.g. `"pipeProgram": "ssh",
  "pipeArgs": ["me@host"], "debuggerPath": "~/hexdbg/hexdbg"`, or `docker` with `["exec",
  "-i", "container"]` and `"quoteArgs": false`. Paths in the configuration are the far side's;
  `sourceFileMap` maps its source paths to yours. `"processId": "${command:pickRemoteProcess}"`
  lists the far side's processes through the same pipe (`ps`, so a Linux or macOS far side). The
  far side needs hexdbg, dbgshim beside it, and .NET.
- **A debugger that is already running** (`"debugServer": 4711`): VS Code connects to a
  `hexdbg --server=4711` instead of starting one -- with `ssh -L 4711:127.0.0.1:4711 host`, the
  debugger runs on the far side and only the port is forwarded.
- The `hexdbg.adapterPath` setting runs a hexdbg of your own (a local build) instead of the
  bundled one; without it and without a bundle, `hexdbg` on `PATH`.

## Building the .vsix

Each [release](https://github.com/hexbinoct/hexdbg/releases) has a ready-made `.vsix` per
platform. To build one yourself:

```
cd hexdbg && cargo build --release
cd ../vscode-extension
npm install
npm run package            # bundles, then packages hexdbg-<target>.vsix for this host
code --install-extension hexdbg-linux-x64.vsix
```

`npm run bundle` (part of `package`) copies this host's release build, stripped of its debug
info, and dbgshim into `bin/<platform>-<arch>/`. dbgshim comes from `$HEXDBG_DBGSHIM`, or the
NuGet cache's `Microsoft.Diagnostics.DbgShim.<rid>` package at the version
`tools/get_dbgshim.py` pins, which it runs to fetch the package when it is missing;
its MIT notice goes beside it. One `.vsix` holds one platform, so `tools/package.js` packages
it for this host's VS Code target (`--target linux-x64`, `darwin-arm64`, `win32-x64`, ...;
measured: the manifest says `TargetPlatform="linux-x64"`, 3.4 MB). Open VSX and the Marketplace
serve each editor its own target's package, so a release builds one on each platform:
`.github/workflows/release.yml` does, and attaches them to a
[GitHub release](https://github.com/hexbinoct/hexdbg/releases). Nothing is published to a
marketplace yet.

## Testing it

```
npm test                   # after cargo build --release
```

Two parts. `test/schema.js` checks `package.json`'s launch and attach attributes against
the adapter's own list (`hexdbg/crates/hexdbg/src/settings.rs`), both ways: an attribute the
adapter ignores, or one it reads that the schema lacks, fails. `test/runTest.js` opens a
portable VS Code (as vscode-smoke does: never the installed one, a throwaway profile) on the
Linq corpus, which has a project and no launch.json, and checks that the extension activates,
that its picker is a command, that it lists processes, and that a missing adapter says where it
looked. It then sends F5's configuration, which builds the project and stops at its `BREAK`
marker; it fetches the provided `hexdbg: build` task, checks the configuration "create a
launch.json file" would write, and launches with `preLaunchTask: "hexdbg: build"`, whose build
must end before the stop; and it runs a `pipeTransport` session through `test/fake-ssh.sh`, which runs its
command line as ssh's far side does (one string, given to a shell), against a debugger whose
path has a space in it, so the session stops at the breakpoint only if the path was quoted;
and it starts `hexdbg --server=0` and stops at the breakpoint through `debugServer` on the
port it prints. `HEXDBG_ADAPTER=` (empty) runs the same against the bundled build instead of
`target/release`. On Linux without a display, run it under `xvfb-run -a`. The portable
VS Code is shared with vscode-smoke through a `.vscode-test` link when one is there.

## Not yet

Publishing to Open VSX and the Marketplace (the publisher name `hexdbg` is a placeholder until an
Open VSX namespace is claimed); copying hexdbg to the far side for a `pipeTransport` (vsdbg's
`getvsdbg.sh` does this for vsdbg).
