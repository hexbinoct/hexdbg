# tools/

Small utilities used to build, test and measure hexdbg. Not a product. Run them from the
repository root.

Downloaded or fetched material (`refs/`, `tools/netcoredbg/`) is gitignored; the script that
restores it is tracked instead. Anything whose numbers decide something goes through
`bench_ready.py` first.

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

**`get_dbgshim.py`** — dbgshim, the runtime's debugger shim, which hexdbg loads and does not
ship in source: the NuGet package `Microsoft.Diagnostics.DbgShim.<rid>` at the version every
test has run with (9.0.661903), SHA-512 checked, unpacked into the NuGet cache where `dotnet
restore` would put it, which is where hexdbg, `vscode-extension`'s `npm run package` and
`package_release.py` look. The last two run it themselves when dbgshim is missing.
`--rid` for another platform, `--dest DIR` to also copy the library beside a binary.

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
