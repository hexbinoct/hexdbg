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
- **launch.json**: "Add Configuration..." offers `hexdbg: launch` and `hexdbg: attach`; every
  setting the adapter reads is in the schema, with its description. The settings, their
  defaults and what each does: `hexdbg/CONFIGURATION.md`. A setting the adapter does not read
  is named on the Debug Console when the session starts.
- **Attach**: `"processId": "${command:pickProcess}"` opens a pick list of processes, .NET
  ones first; or `processName`.
- The `hexdbg.adapterPath` setting runs a hexdbg of your own (a local build) instead of the
  bundled one; without it and without a bundle, `hexdbg` on `PATH`.

## Building the .vsix

```
cd hexdbg && cargo build --release
cd ../vscode-extension
npm install
npm run package            # bundles, then packages hexdbg-<version>.vsix
code --install-extension hexdbg-0.1.0.vsix
```

`npm run bundle` (part of `package`) copies this host's release build, stripped of its debug
info, and dbgshim into `bin/<platform>-<arch>/`. dbgshim comes from `$HEXDBG_DBGSHIM`, or the
NuGet cache's `Microsoft.Diagnostics.DbgShim.<rid>` package, as the adapter itself finds it;
its MIT notice goes beside it. One `.vsix` holds one platform. Open VSX and the Marketplace
take one per target (`vsce package --target linux-x64`, ...), which a release would build on
each platform; nothing is published from here.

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
marker. `HEXDBG_ADAPTER=` (empty) runs the same against the bundled build instead of
`target/release`. On Linux without a display, run it under `xvfb-run -a`. The portable
VS Code is shared with vscode-smoke through a `.vscode-test` link when one is there.

## Not yet

Per-platform packages and publishing (the publisher name `hexdbg` is a placeholder until an
Open VSX namespace is claimed); `pipeTransport` (a debugger on another machine over ssh or
docker); a launch.json generator that writes a build task.
