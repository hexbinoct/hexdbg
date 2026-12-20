# hexdbg — workspace root

Working directory for an open-source .NET debugger and its supporting tools.

**One repo, holding the decision records, the tools and every project folder.** It was
three until 2026-08-31 — the root versioned only the index and each project folder was its
own `git init`, so that any one of them could be published and licensed separately. That
independence cost three remotes and bought nothing, so they were merged in with their
histories rather than squashed; see Conventions below for where the pre-merge commits
went.

## Contents

| Path | What it is | Git |
|---|---|---|
| `NEXT.md` | **Resume point. Read this first.** Current state and the answer to "what's next". | tracked |
| `ROADMAP.md` | The plan: decisions, landscape, gap analysis, phases, standing rules. Read after `NEXT.md`. | tracked |
| `WHY-RUST.md` | **The engine language decision and the evidence for it.** Permanent record; includes what would reverse it. | tracked |
| `ROADMAP.prev.md` | Previous revision, kept for diffing decisions. Superseded by git history; safe to retire. | tracked |
| `tools/` | Small cross-project utilities. Not a product. | tracked |
| `tools/netcoredbg/` | netcoredbg 3.2.0-1092: the S0 control and the first differential oracle. Restored by `tools/get_netcoredbg.py`, which picks the build for the host (win64, osx-arm64, linux-amd64, linux-arm64) and pins the version. | ignored |
| `refs/` | Upstream source fetched for reference, never built against: the CoreCLR debugging headers (`tools/fetch_idl.py`) and a shallow sparse checkout of `dotnet/runtime`'s CoreLib and `coreclr/debug` (`tools/get_runtime_src.py`). Both pinned by `tools/runtime_pin.py` to the runtime the debuggee runs. | ignored |
| `difftest/` | **Phase 0 differential correctness harness** (`ROADMAP.md` §6.1). Diffs DAP responses between independent debuggers over DAP; netcoredbg and sharpdbg are the oracles, and `hexdbg` is the third arm. The thing that makes model-assisted development safe. | tracked |
| `hexdbg/` | **The engine (Phase 1), Rust.** Cargo workspace: `icordebug` (bindings generated from the IDL, dbgshim, the managed-callback object), `ppdb` (portable PDB reader), `csharp-expr` (a C# expression parser, diffed against Roslyn offline), `cil` (a CIL interpreter that owns no memory), `engine`, and the `hexdbg` DAP binary. `hexdbg/FEATURES.md` says what it can do and where it stops, for a user; `hexdbg/COMPARISON.md` measures it against netcoredbg and sharpdbg, on the corpus and on a real application (Jellyfin, an ASP.NET Core server of about 30 projects, 2026-11-01); `hexdbg/DESIGN.md` records the decisions; `hexdbg/CONFIGURATION.md` lists every launch and attach setting. Milestones 1-3 delivered 2026-09-01; **Phase 1 is finished and Phase 2 (value presentation) has landed `$exception`, `DebuggerDisplay`, `DebuggerBrowsable` and collection views.** The engine is an arm in every difftest scenario. **Phase 3, the expression evaluator**: an IL interpreter that answers getters, calls, lambdas, LINQ and user-defined operators without func-eval, with func-eval under the `funcEval` setting's rules; its design and decisions are `hexdbg/EVALUATOR.md`. **As of 2026-10-24 the DAP surface also has** completions, step-in targets, set next statement and restart frame, modules / loaded sources / embedded and SourceLink sources, a symbol-server client, value formatting, cancel, inline breakpoints, read/write memory, disassembly with instruction stepping and breakpoints, async call stacks, `sourceFileMap`, `envFile`, a program in VS Code's terminal, attach by name or to a process paused at startup, and DAP over TCP (`--server`); since 2026-10-25 also Run Without Debugging (`noDebug`), collection views walked from fields for linked, tree, concurrent and immutable collections, and LINQ chains through their intermediates; `ROADMAP.md` §4 says what each does and does not. | tracked |
| `vscode-smoke/` | **The real VS Code debug client against the release build**, as an integration test: a throwaway extension registers the `hexdbg` debug type and records every DAP message, and fifteen sessions (232 checks, 2026-10-25) check what a user does -- among them (breakpoints, conditional, hit-count and function breakpoints, logpoints, stack, locals, watch/hover/REPL evaluate, `setVariable` and `setExpression`, step over/in/out and over an `await`, a first-chance exception, pause, two threads stopping on one breakpoint, restart, attach by pid, exit code). `npm test` downloads a portable VS Code once and never touches the installed one. **Not the Phase 8 extension.** See `vscode-smoke/README.md`. | tracked |
| `vscode-extension/` | **The Phase 8 extension, first cut (2026-10-25).** The `hexdbg` debug type for VS Code and the Open VSX editors: the launch/attach schema (checked against the adapter's own settings list), the adapter found from a setting, the bundle or `PATH`, a process picker, F5 with no launch.json, a provided `hexdbg: build` task, and `pipeTransport` (ssh / docker exec) with a remote process picker. `npm run package` makes a one-platform `.vsix` with the stripped adapter and dbgshim. Its own VS Code test drives F5, the build task and a pipe session to a breakpoint. Not published. See `vscode-extension/README.md`. | tracked |
| `wip/` | Work built and parked for a decision of the user's, one dated folder each: a README saying what is decided and what is not, and the patches, not applied. `NEXT.md` names each where it matters. | tracked |
| [hexdbg-ui](https://github.com/hexbinoct/hexdbg-ui) | **A separate repo, not a folder here.** A standalone debugger window (Rust + egui) for Windows, Linux and macOS, for debugging without an IDE. It runs the `hexdbg` binary over DAP like any editor and pins a hexdbg commit; what it needs is added to hexdbg as a capability (the `showRegisters` Registers scope was the first), never as UI. | separate repo |
| `spike-s0/` | Language decision spike: C# vs Rust, measured on FFI-saturated object-graph expansion. Both arms built and measured; results in `spike-s0/RESULTS.md`. See `WHY-RUST.md` for the conclusion. **`mac-smoke.sh` ran on the M4 on 2026-08-31 and the arm64 ABI question is answered** — same checksum as Windows and Linux; see `NEXT.md` and `ROADMAP.md` §6.9. | tracked |

## License

Licensed under either of

- the Apache License, Version 2.0 (`LICENSE-APACHE`, or
  <http://www.apache.org/licenses/LICENSE-2.0>), or
- the MIT License (`LICENSE-MIT`, or <http://opensource.org/licenses/MIT>)

at your option. That covers everything in this repository that is ours. What is derived
from elsewhere keeps its own licence and notice: the programs under
`difftest/corpus/ported/` come from the netcoredbg test-suite (MIT, Samsung; see the
`NOTICE.md` there). The oracles and the `dotnet/runtime` sources are fetched, never
committed, and each is under its own licence.

Unless you explicitly state otherwise, any contribution intentionally submitted for
inclusion in this work by you, as defined in the Apache-2.0 license, shall be dual licensed
as above, without any additional terms or conditions.

## Conventions

- **One folder per project, one repo for all of them.** Until 2026-08-31 each folder was
  its own `git init`, ignored from the root, so that any one of them could be published
  and licensed on its own. That independence cost three remotes to maintain and bought
  nothing, so they were merged in with their histories rather than squashed. The old
  commits are still reachable — `git log` shows all thirty — but they recorded their paths
  at the *old* repo root, so `git log -- spike-s0` does not find them; `git log --all` or
  a plain `git log` does.
- New project folders get a one-line entry in the table above when created.
- Downloaded or fetched material (`refs/`, `tools/netcoredbg/`) is ignored; the script
  that restores it is tracked instead.
- Anything measured goes through `tools/bench_ready.py` first (see below).

## tools/

**`bench_ready.py`** — answers whether benchmark numbers from this machine can be
trusted. Windows `LastBootUpTime` does *not* move across hibernate/resume, so uptime
alone cannot tell you; this reads Kernel-Boot event 27 (startup type) and
Power-Troubleshooter event 1 (resumes since startup) instead. It also fails **on battery**
and reports the *effective* CPU clock from the performance counter — a cold-booted laptop
on battery passed every earlier check while running at 48% of nominal, which is enough to
move not just the timings but the ratio between two arms.

```
python tools/bench_ready.py [--verbose]
# exit 0 = CLEAN (cold boot, no sleep cycles)  -> measure
# exit 1 = DIRTY (reboot first)                -> numbers are not trustworthy
# exit 2 = UNKNOWN (event log unreadable)      -> reboot rather than guess
```

Required before any run whose numbers decide something (ROADMAP §8.3, §10.6.1).

**`ci_local.py`** — the ROADMAP §6.4 matrix, run on hardware we own. `.github/workflows/
difftest.yml` is `workflow_dispatch` only as of 2026-09-01: one fire is ten jobs, two of
them macOS at a 10x minute multiplier, about 420 included minutes against a 2,000/month
allowance, so five pushes exhausted the month. Two machines cover all four §0 targets —
`win-x64` and `linux-x64` (container) here, `osx-arm64` and `linux-arm64` (container,
native arm64) on the M4 — which is what ROADMAP D3 assumed all along. `NEXT.md` has the
measured numbers and what would justify turning the hosted matrix back on.

```
python tools/ci_local.py --controls     # 216 negative-control checks (2026-11-15), seconds, no SDK
python tools/ci_local.py --all          # controls, engine build + tests, full suite
python tools/ci_local.py --docker       # linux-x64 from a clean clone in a container
python tools/ci_local.py --crossdiff captures-win-x64 captures-osx-arm64
python tools/ci_local.py --install-hook # pre-push runs --controls
```

`--docker` clones the repo *inside* the container from a read-only mount, which is the one
guarantee a developer box cannot give: that `get_netcoredbg.py` and `get_sharpdbg.py` still
work from a bare checkout. `--pack` zips a capture archive for the trip between machines,
since `captures-*/` is gitignored.

**`get_netcoredbg.py`** — downloads the official netcoredbg release for the host (win64,
osx-arm64, linux-amd64, linux-arm64) into `tools/netcoredbg/`. Currently 3.2.0-1092, the
version ROADMAP §3 baselines against.

**`get_sharpdbg.py`** — the second oracle. sharpdbg publishes no plain zip, so this clones
it into `refs/sharpdbg` and builds it (needs a .NET 11 SDK beside the .NET 10 one); the exact commit is recorded in
`refs/sharpdbg-version.txt`, which difftest reports.

**`netcoredbg_control.py`** — drives that netcoredbg against the spike debuggee, both
launching and attaching. Written as a control experiment (is a failure ours or the
environment's?) and it is the seed of the differential oracle in ROADMAP §6.1. When a
debugger bug resists more than two or three hypotheses, run this before guessing again.

**`fetch_idl.py`** — downloads the CoreCLR debugging headers (`cordebug.idl`, `cor.h`,
`corhdr.h`) into `refs/coreclr-inc/`. Fetched, never committed, and pinned to an exact
commit by `runtime_pin.py`: it read `main` until 2026-09-14, and pinning it immediately
showed that `bindings.rs` had been generated from headers ahead of the shipped runtime.

**`runtime_pin.py`** — the one place `dotnet/runtime` is pinned, shared by the two tools
that read from it. It must match the runtime the debuggee executes; both tools say so out
loud when this box's `dotnet` disagrees. **The three machines are on three different
patches** (win 10.0.1, osx 10.0.11, linux 10.0.12 -- a cloud box takes whatever is current,
10.0.13 on 2026-11-13), so the pin is exact on one and close on
the others; the warning is not a request to bump it, because it also governs what is
generated. Read another box's patch with `get_runtime_src.py --version 10.0.11`, which
lands in its own directory.

**`get_runtime_src.py`** — a shallow, sparse, pinned checkout of `System.Private.CoreLib`
(both halves) and `src/coreclr/debug` into `refs/runtime`, with `--grep RE` for asking it
questions and `--version X.Y.Z` for reading a patch other than the pinned one. It exists because the project held interface *declarations* and no bodies, so
"what does this CoreLib method say" was answered by running the debugger and reading what
came back — the right instrument for what a program is doing, the wrong one for what a
method says. **Source is for knowing what to expect; the harness is for confirming what the
program does.** MIT: read freely, attribute anything copied, and when a body turns out to be
a placeholder the JIT rewrites, refuse and say so rather than reimplementing the JIT.

**`lowering-oracle/`** — a C# snippet in, its IL out, offline. The only oracle here that is
predictive rather than forensic: it says what to build a binder for, instead of scoring one
already built.

```
dotnet run --project tools/lowering-oracle -- --ask 'dict["c"]'
# callvirt Dictionary<string,int>::get_Item(!0)
```

A 79-construct corpus of what Phase 3's remaining milestones will meet is committed with its
answers (`corpus/lowering.jsonl`), so they read on a machine with no .NET SDK.

**`roslyn-oracle/`** — Roslyn's reading of an expression as JSON, one line per expression:
the parser oracle `csharp-expr` is diffed against, offline and never in the debugger.

**`gen_primitive_corpus.py`** — generates the primitive-evaluation corpus
(`hexdbg/crates/engine/tests/corpus/primitives.txt`); generated so that it mixes what a
hand-written corpus did not.

**`pdbdump/`** — sequence points and async stepping information of a built dll's methods,
read from its portable PDB.

**`package_release.py`** — packages this host's release build for a DAP client other than
the VS Code extension: the stripped adapter, dbgshim, the licence notices and
`CONFIGURATION.md`, as `hexdbg-<version>-<rid>.tar.gz` (`.zip` on Windows).

**`idl_vtable.py`** / **`idl_sig.py`** — print COM vtable slot order and full method
signatures for named interfaces, read from those headers.

```
python tools/idl_vtable.py ICorDebugValue ICorDebugObjectValue
python tools/idl_sig.py ICorDebugManagedCallback
python tools/idl_sig.py --cor IMetaDataImport      # read cor.h instead of cordebug.idl
```

**Slot order is generated, never typed from memory.** A wrong slot is an indirect call to
the wrong function through a raw pointer, with no compiler to catch it. These two scripts
are what made the Rust arm's bindings correct on the first run, and they seeded
**`gen_cordebug.py`**, the binding generator Phase 1 wanted (`WHY-RUST.md`, "what this
costs us"): it emits `hexdbg/crates/icordebug/src/bindings.rs` — every interface in
`cordebug.idl` plus the `IMetaData*` family from `cor.h`, each slot typed from its
signature, with a size assertion per vtable. `--check` says whether the committed file is
stale. Never edit the output.

**`aot_publish.bat`** — NativeAOT publish of the S0 C# arm. It exists because the plain
`dotnet publish` cannot do it on this machine: AOT needs a self-contained publish while the
csproj sets `SelfContained=false`, and ILC shells out to `vswhere.exe`, which is not on
PATH here — so the script runs the publish under VsDevCmd.
