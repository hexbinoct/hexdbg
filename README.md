# hexdbg — workspace root

Working directory for an open-source .NET debugger and its supporting tools.

**This folder is an index, not a codebase.** It *is* a git repo, but it versions only
the index, the decision records and `tools/` — never the project folders. Each project
below is its own independent repo, ignored here, so it can be published, versioned and
licensed on its own.

That split was reconsidered on 2026-08-30: leaving the root unversioned meant the
decision records had no history, which `ROADMAP.prev.md` was a hand-maintained
workaround for. Independent publishing never required the *index* to be unversioned.

## Contents

| Path | What it is | Git |
|---|---|---|
| `NEXT.md` | **Resume point. Read this first.** Current state and the answer to "what's next". | tracked |
| `ROADMAP.md` | The plan: decisions, landscape, gap analysis, phases, standing rules. Read after `NEXT.md`. | tracked |
| `WHY-RUST.md` | **The engine language decision and the evidence for it.** Permanent record; includes what would reverse it. | tracked |
| `ROADMAP.prev.md` | Previous revision, kept for diffing decisions. Superseded by git history; safe to retire. | tracked |
| `tools/` | Small cross-project utilities. Not a product. | tracked |
| `refs/` | Upstream headers fetched for reference (`cordebug.idl`, `cor.h`, `corhdr.h`). Restored by `tools/fetch_idl.py`. | ignored |
| `difftest/` | **Phase 0 differential correctness harness** (`ROADMAP.md` §6.1). Diffs DAP responses between debuggers; netcoredbg is the first oracle. The thing that makes model-assisted development safe. | own repo |
| `spike-s0/` | Language decision spike: C# vs Rust, measured on FFI-saturated object-graph expansion. Both arms built and measured; results in `spike-s0/RESULTS.md`. See `WHY-RUST.md` for the conclusion. | own repo |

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

**`get_netcoredbg.py`** — downloads the official netcoredbg win64 release into
`tools/netcoredbg/`. Currently 3.2.0-1092, the version ROADMAP §3 baselines against.

**`netcoredbg_control.py`** — drives that netcoredbg against the spike debuggee, both
launching and attaching. Written as a control experiment (is a failure ours or the
environment's?) and it is the seed of the differential oracle in ROADMAP §6.1. When a
debugger bug resists more than two or three hypotheses, run this before guessing again.

**`fetch_idl.py`** — downloads the CoreCLR debugging headers (`cordebug.idl`, `cor.h`,
`corhdr.h`) into `refs/coreclr-inc/`. Fetched, never committed.

**`idl_vtable.py`** / **`idl_sig.py`** — print COM vtable slot order and full method
signatures for named interfaces, read from those headers.

```
python tools/idl_vtable.py ICorDebugValue ICorDebugObjectValue
python tools/idl_sig.py ICorDebugManagedCallback
python tools/idl_sig.py --cor IMetaDataImport      # read cor.h instead of cordebug.idl
```

**Slot order is generated, never typed from memory.** A wrong slot is an indirect call to
the wrong function through a raw pointer, with no compiler to catch it. These two scripts
are what made the Rust arm's bindings correct on the first run, and they are the seed of
the binding generator Phase 1 wants (`WHY-RUST.md`, "what this costs us").

**`aot_publish.bat`** — NativeAOT publish of the S0 C# arm. It exists because the plain
`dotnet publish` cannot do it on this machine: AOT needs a self-contained publish while the
csproj sets `SelfContained=false`, and ILC shells out to `vswhere.exe`, which is not on
PATH here — so the script runs the publish under VsDevCmd.
