# Resume here

Last session: 2026-08-31. Read this first, then `WHY-RUST.md`, then `ROADMAP.md`.

## The answer to "what's next"

**Spike S0 is finished and the language decision is recorded: Rust** (`WHY-RUST.md`).
Every validity condition in ROADMAP §10.6 is met, including the Linux smoke test.

**Phase 0: §6.1 and §6.2 are done.** `difftest/` drives **two** debuggers over DAP,
netcoredbg 3.2.0-1092 and sharpdbg `c182eb2`, captures stack/scopes/variables/evaluate,
normalises, diffs and routes every divergence to triage. Six scenarios, three arms
(netcoredbg/net10, netcoredbg/net9, sharpdbg/net10), green.

```
cd difftest
python -m difftest.run scenarios/*.json     # the suite, three arms
python tests/test_diffing.py                # 34 negative controls on the differ itself
```

`python tools/get_sharpdbg.py` (repo root) clones and builds the second oracle and pins
its commit in `refs/sharpdbg-version.txt`. `refs/` is fetched, not committed, so on a
fresh checkout that has to run before the suite will.

Next, in this order:

1. **Port netcoredbg's 95-dir suite (§6.3)** — MIT, preserve attribution, MI→DAP. The
   largest mechanical task in Phase 0 and a good model workload. Now the highest-value
   step, since the second-adapter one is finished.
2. **Stepping, conditional breakpoints, logpoints, multi-thread** — not covered at all
   yet, and the sharpdbg diff has already shown that stack composition is where the two
   implementations disagree most sharply (see below), so stepping is likely to be rich.
3. **CI matrix (§6.4)**, including flake quarantine (one flaky path is already recorded).

Two smaller things the sharpdbg work left open:

* `tools/get_sharpdbg.py` builds from source because sharpdbg publishes no plain zip.
  That means the second oracle needs a .NET 10 SDK on any machine that runs the suite —
  worth remembering when §6.4's CI matrix is written.
* The 197 `gap` adjudications are effectively a measured feature backlog for §4B and §4C.
  Nothing reads them as such yet.

Then Phase 1, the engine core. Two things worth doing early there, both argued in
`WHY-RUST.md`:

1. **Deliver the `Stopped<'_>` lifetime encoding.** It is the strongest non-performance
   argument for Rust and it is *not yet implemented* — `ComPtr` has no lifetime parameter,
   so use-after-continue is currently as possible in the Rust arm as it was in C#. Until
   it ships, that argument is a promise.
2. **Generate the ICorDebug bindings rather than hand-writing them.** The spike declared
   ~20 interfaces by hand; the real surface is several hundred. `tools/idl_vtable.py` and
   `tools/idl_sig.py` already extract slot order and signatures from `refs/coreclr-inc/` —
   that is the seed of a generator.

## State

| | |
|---|---|
| Decisions made | Own project. Fresh engine. netcoredbg = oracle + test donor. Agent-first architecture. **Engine language: Rust** (`WHY-RUST.md`). |
| Spike S0 | **Complete.** Both arms built, measured cold, Linux smoke test passed. |
| Phase 0 | **Under way.** `difftest/` working, two oracles diffed; §6.1/§6.2 done; §6.3/§6.4 outstanding. |
| Open | Nothing blocking. |

## What difftest has already measured

Full write-up in `difftest/README.md`. Adding sharpdbg took the six scenarios from 0
divergences to **441**, all adjudicated — 197 `gap` (real, one arm worse, deliberately not
blessed) and 244 `expected`. Do not re-derive these:

- **`DebuggerDisplay`, `DebuggerBrowsable` and `DebuggerTypeProxy`: sharpdbg honours all
  three, netcoredbg honours none.** ROADMAP §4C calls `DebuggerDisplay` the best
  visible-quality return in the project; there is now a working implementation to diff
  against, not just a baseline of nothing.
- **The §4B evaluator gap is wider than `numbers.Length`.** netcoredbg also fails
  `empty.Length`, `Nullable<T>.HasValue`, a property through a generic (`named.Name`), a
  nested tuple field (`named.Where.Y`) and `span[3]`. It *does* resolve `names.Count` and
  `chain.Next.Name` — the boundary is the finding, not the headline.
- **Neither oracle is a ceiling.** sharpdbg fails `grid[1,2]` on a 2-D array (its IL
  interpreter cannot resolve the multi-dim `Get()`), returns a failed `evaluate` as
  `success: true` with the error text in `result` (the §5 agent-facing failure mode
  exactly), and lists a state machine's explicit-interface `.Current` properties as locals.
- **netcoredbg reports already-unwound frames as live** — stopped inside a `catch` it
  returns the throw site and the `try` call site as live frames; sharpdbg returns one frame.
  Both agree on the top frame, so it is the frame *list*, not the stop location.
- netcoredbg func-evaluates the `List<T>.Item` indexer during expansion and it throws
  `TargetParameterCountException`; timing-dependent, quarantined as `flaky`.

## S0 result in one table

Windows, cold boot, all arms producing identical counts and checksum `0x75D522212143DBAA`:

| Arm | median | peak RSS |
|---|---:|---:|
| C# NativeAOT (the candidate ROADMAP §10.1 named) | 1095.8 ms | 54.3 MB |
| C# Release JIT | 252.2 ms | 65.4 MB |
| Rust release | 35.0 / 43.2 / 35.6 / 44.3 ms | ~20 MB |
| Rust release, Linux container | 25.6 ms | 13.6 MB |

Rust 25–31× faster than C#-AOT, ~6× faster than the best C# configuration. The Linux row
is a portability result, **not** a cross-platform benchmark — same host under WSL2, and
the C# arm was never built for Linux (`.csproj` pins `win-x64`).

## Three findings that overturned earlier assumptions

Written up in `spike-s0/RESULTS.md` and `WHY-RUST.md`. Do not re-derive them.

1. **NativeAOT is 4.3× SLOWER than JIT** here, not faster. PGO explains only ~25% of the
   JIT's lead. Leading but *unproven* cause: ClrDebug 0.4.2 emits IL at runtime
   (`DynamicMethod` ×17), which NativeAOT cannot do. AOT-*compatible* ≠ AOT-*fast*.
2. **The workload is NOT IPC-bound.** The old "~34.5 µs per visit, essentially all
   ICorDebug round-trip" claim was wrong: Rust does the same call sites at ~4.6 µs per
   visit, so ~86% of the C# JIT time and ~97% of the AOT time was client-side overhead.
3. **Cold boot made the C# arm *slower*** (304–314 ms) than the hibernation-dirty run
   (264 ms) — the opposite of the expected direction. Still run `bench_ready.py`; just do
   not assume dirty means slow.

## Before any deciding measurement

```
python tools/bench_ready.py     # must print CLEAN (exit 0)
```

Windows `LastBootUpTime` does not move across hibernate, so uptime cannot tell you this —
the script reads Kernel-Boot 27 and Power-Troubleshooter 1.

`bench_ready.py` now also fails **on battery** and reports the effective CPU clock — a
cold-booted laptop on battery used to pass every check it made, while running at 48% of
nominal.

**Bad conditions change the ratio, not just the absolute numbers.** Re-run on battery and
post-sleep, the Rust arm went 35-44 -> 92.7 ms while C# went 252-261 -> 294.9 ms, turning a
5.7-7.5x gap into 3.2x. The decision survives (>=2x either way) but never quote a multiple
without the machine state. All S0 numbers were taken with **turbo disabled in BIOS**
(2.30 GHz base) — constant across arms, so unbiased, but not reproducible on a boosting
machine. Variance was ~3% for C#;
Rust ran 35.0 / 43.2 / 35.6 / 44.3 ms on Windows (~26% spread), so quote a range,
not one run. The same binary on Linux was much steadier at 24.8-26.8 ms.

## Reproduce S0

```
dotnet build spike-s0/src/Debuggee
cargo build --release --manifest-path spike-s0/src/harness-rust/Cargo.toml
spike-s0/src/harness-rust/target/release/harness-rust.exe \
  F:/ru/myprojects/Aug/hexdbgProject/spike-s0/src/Debuggee/bin/Debug/net10.0/Debuggee.exe 9 25 3000
```

Pass the debuggee as an **absolute** path — both harnesses resolve it against their own
working directory, and `dotnet run` does not use the repo root.

C# NativeAOT arm: `tools/aot_publish.bat` (runs under VsDevCmd; ILC cannot find
`vswhere.exe` here, and AOT needs a self-contained publish while the csproj sets
`SelfContained=false`).

Linux: `docker build -f spike-s0/Dockerfile.linux-smoke -t hexdbg-s0-linux spike-s0` then
`docker run --rm --cap-add=SYS_PTRACE --security-opt seccomp=unconfined hexdbg-s0-linux`.
ICorDebug needs ptrace; without those flags the attach fails. The container compiles
natively, so no `rustup target add` is involved.

## Hardware available

- **Windows** (this box): razer blade, i7-11800H, RTX 3070. Intel Turbo Boost is
  **disabled in BIOS** (2.30 GHz base) — deliberate, and good for measurement
  determinism. All S0 numbers were taken here.
- **M4 MacBook Pro** — available on request, offered 2026-08-30. Not yet used.

**What the Mac is uniquely needed for**, in priority order. Nothing else can substitute,
because these are properties of the platform and the instruction set, not of the code:

1. **arm64 ABI validation of the hand-built COM layer.** Every ICorDebug vtable, thunk and
   callback in `spike-s0/src/harness-rust/` has only ever executed on x86-64. `extern
   "system"` is a different calling convention on AArch64 (AAPCS64), and the four
   `ICorDebugManagedCallback` vtables mscordbi calls *into* are exactly where an ABI
   mismatch would land. This is the single highest-value use of that machine, and it is
   also a ROADMAP §0 target platform (`osx-arm64`).
2. **ROADMAP §6.5 — macOS signing / entitlements.** §6.5 says do it *now* because it gates
   everything on that platform: a debugger needs `com.apple.security.cs.debugger` (or
   root) and `task_for_pid` access. Hitting that wall early is the point — it is a finding,
   not a failure.
3. **`linux-arm64` by proxy.** A working AArch64 arm is most of the evidence that the
   fourth target platform is reachable.

**Not** a reason to use it: comparing M4 timings against the Windows numbers. Different
OS, different ISA, different memory system — and the ratio is already known not to be
condition-invariant. Any numbers from there are a fresh baseline, never a comparison.

**Prepared and ready to run, 2026-08-30 — `spike-s0/mac-smoke.sh`.** Expected to be run
on the evening of **2026-08-31**. It checks prerequisites, fetches the `osx-arm64`
dbgshim, builds both halves, runs the arm, and writes `mac-smoke-result.txt` to push back
with `noted`. `proc.rs` gained a Darwin branch (`lsof` for the loaded `libcoreclr.dylib`,
`getrusage` for peak RSS) and `shim.rs` now derives the RID from the host.

**One snag to settle first: `spike-s0/` has no git remote**, so the Mac cannot clone it.
Copy the folder across, or add a remote. The script itself needs no git. Still open as of
2026-08-31; to be settled before leaving the office that day.

The single thing to look at in the output: **checksum `0x75D522212143DBAA`**. Identical to
Windows and Linux means the hand-built COM vtables are correct under AAPCS64 and the arm64
question is answered. A permission failure instead is ROADMAP §6.5 arriving on schedule.

(`tools/get_netcoredbg.py` is still win64-only, which only matters if difftest is ever run
there.)

Working across the two boxes: `python ~/.claude/bin/noted.py push "topic" -f results.md`
carries results back, per the global instructions.

## Hard-won facts — do not rediscover these

1. **Never call `Continue` from inside an ICorDebug managed callback.** Re-entrant
   continue tears the debuggee down and looks exactly like an attach failure. Queue the
   controller, continue from a pump thread. Both arms do this.
2. **COM references must be rooted** — ClrDebug's RCWs in C#, and in Rust the breakpoint
   `ComPtr` (held in `Session.breakpoint`). Dropped, the debugger silently detaches.
3. **`dbgshim` is not in the shared runtime after .NET 6.** NuGet
   `Microsoft.Diagnostics.DbgShim.<rid>`; newest is 9.0.661903, **no 10.x exists**, and the
   9.0 shim drives a .NET 10 target fine — verified on both Windows and Linux.
4. **Vtable slot order comes from the IDL, never from memory.** `tools/idl_vtable.py` and
   `tools/idl_sig.py` extract it from `refs/coreclr-inc/` (fetched by
   `tools/fetch_idl.py`). A wrong slot is an indirect call to the wrong function.
5. **When stuck, run the control experiment before the next guess.** What broke the C#
   arm open was attaching netcoredbg to the same debuggee (`tools/netcoredbg_control.py`).

## Also true and easy to forget

- `tools/netcoredbg/` holds netcoredbg 3.2.0-1092 (the ROADMAP baseline version). It is
  both the S0 control and the first differential oracle for Phase 0 (`ROADMAP.md` §6.1).
- The debuggee multi-targets `net10.0;net9.0` so the runtime can be varied.
- Root is not a git repo by design; `spike-s0/` has its own. `refs/` is fetched, not
  committed.
