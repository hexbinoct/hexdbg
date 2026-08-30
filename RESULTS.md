# S0 — measurements

Both arms built and measured 2026-08-30 on a **cold-booted** machine
(`python tools/bench_ready.py` printed CLEAN: cold boot 0x0, no sleep cycles since),
satisfying ROADMAP §10.6.1.

Every configuration below walked the **identical graph in the identical order**:

```
values=7669  objects=512  fields=4091  elements=3577  strings=2045
nulls=512    capped=0     failures=0
checksum=0x75D522212143DBAA
```

That is ROADMAP §10.6.3 satisfied — no arm is fast because it skipped nodes. Zero failed
reads everywhere, so every measurement is of the intended operation.

Common to all runs: debuggee `Debuggee.exe` (Debug, net10.0) held constant so only the
harness varies; depth 9, 25 hits, 5 warmup discarded, `max_depth` 64.

## The numbers

| Arm | Build | median | p95 | peak RSS |
|---|---|---:|---:|---:|
| C# | Debug JIT, run 1 | 313.9 ms | 341.9 ms | 65.0 MB |
| C# | Debug JIT, run 2 | 304.7 ms | 343.8 ms | 64.8 MB |
| C# | Release JIT, run 1 | 252.2 ms | 273.9 ms | 65.4 MB |
| C# | Release JIT, run 2 | 261.0 ms | 309.4 ms | 65.2 MB |
| C# | Release JIT, `TieredPGO=0` | 331.1 ms | 390.4 ms | 63.6 MB |
| C# | Release JIT, `TieredCompilation=0` | 321.7 ms | 357.5 ms | 64.2 MB |
| **C#** | **NativeAOT, run 1** | **1095.8 ms** | 1145.2 ms | 54.3 MB |
| **C#** | **NativeAOT, run 2** | **1099.0 ms** | 1144.9 ms | 53.7 MB |
| Rust | debug | 41.5 ms | 41.9 ms | 20.5 MB |
| **Rust** | **release, run 1** | **35.0 ms** | 39.2 ms | 20.1 MB |
| **Rust** | **release, run 2** | **43.2 ms** | 50.4 ms | 19.7 MB |
| **Rust** | **release, run 3** | **35.6 ms** | 36.9 ms | 19.7 MB |
| **Rust** | **release, run 4** | **44.3 ms** | 48.2 ms | 19.7 MB |
| Rust | release, **Linux** (container) | 25.6 ms | 26.8 ms | 13.6 MB |

Run-to-run variance is ~3% for C#. Rust on Windows ran 35.0 / 43.2 / 35.6 / 44.3 ms —
a genuine ~26% spread, not one outlier — so the comparisons below use its **pessimistic**
end (44.3 ms) rather than its best. The same binary on Linux was far steadier
(24.8–26.8 ms across 20 samples), which points at Windows-side timing noise rather than
anything in the arm.

## Against the ROADMAP §10.3 pass/fail table

The candidate §10.1 actually names is **C# on ClrDebug + NativeAOT**, and the threshold
table is written against "C#-AOT".

| Comparison | Ratio |
|---|---|
| **C#-AOT vs Rust** (the specified comparison) | **~25×–31× slower** |
| Best C# configuration (Release JIT) vs Rust | 5.7×–7.5× slower |
| Peak RSS, any C# vs Rust | 2.6×–3.3× |

Both land far past the `≥2×` row: **"Rust is justified on evidence."** Even taking the
most C#-favourable configuration against the slowest Rust run, the gap is ~6×, which is
an order of magnitude outside the ±20% band that would have kept C#.

§10.3 also requires investigating *why* before committing. Two findings follow.

## Finding 1 — NativeAOT is 4.3× slower than JIT, not faster

This inverts the assumption behind §10.1's shortlist. The AOT build is correct (identical
checksum) but 1096 ms against the JIT build's 252 ms.

It is **not** explained by the JIT's dynamic PGO: disabling `TieredPGO` costs the JIT
build only ~25% (261 → 331 ms), and disabling tiering entirely costs ~23% (322 ms).
Neither approaches a 4.3× gap.

**Leading hypothesis, not yet proven:** ClrDebug 0.4.2 emits IL at runtime for its vtable
dispatch — `ClrDebug.dll` references `DynamicMethod` 17 times alongside `Emit`, plus a
single `GetDelegateForFunctionPointer`. NativeAOT cannot emit IL, so the fast path is
unavailable and some fallback runs instead. That is consistent with the size and shape of
the penalty, but confirming it means decompiling ClrDebug's dispatch path, which has not
been done.

The distinction that matters for §10.1: ClrDebug is AOT-**compatible** (it runs, and it is
correct). It is not AOT-**fast**. Those were conflated.

## Finding 2 — the workload is not IPC-bound

ROADMAP §10.7 recorded "~34.5 µs per value visit, essentially all ICorDebug round-trip"
and called it measured support for §10.2's premise. **The Rust arm disproves that.**

| Arm | per value visit |
|---|---:|
| C# NativeAOT | ~143 µs |
| C# Release JIT | ~33 µs |
| Rust release | ~4.6 µs |

The walker is a literal port, so every arm hits the same ICorDebug call sites in the
same order against the same mscordbi and the same debuggee. ClrDebug may issue further
calls of its own underneath — that possibility only moves the C# figure up, never down.
So the shared cross-process cost is **bounded above by the fastest arm: ≤4.6 µs per
visit**, and at least ~86% of the C# JIT arm's time and ~97% of the AOT arm's was
client-side overhead rather than ICorDebug round-trip.

The bound is what carries the argument; the exact split between mscordbi and the Rust
binding inside that 4.6 µs was not measured, and would need per-call instrumentation.

This cuts against the reasoning that made language choice look like it did not matter
here. On this workload it dominates.

## Measurement conditions, and how much they move the numbers

**Every number above was taken with Intel Turbo Boost disabled in BIOS** (i7-11800H pinned
at its 2.30 GHz base), on AC power, after a verified cold boot. Turbo has been off for
several days, so it was constant across all arms and did not bias the comparison — but it
means the absolute timings are not reproducible on a machine that boosts to 3 GHz+.

Keeping turbo off is the right call for this kind of measurement: boost decays as the chip
heats, which makes long runs drift, and a fixed clock is far more reproducible. If it is
ever re-enabled, re-measure **both** arms in the same session; never compare a number from
one configuration against a number from the other.

### A re-measurement under bad conditions

Later the same day, both arms were re-run while the machine was **on battery** (mains power
had failed) *and* after one sleep cycle:

| Arm | cold boot, AC | on battery, post-sleep |
|---|---:|---:|
| Rust release | 35-44 ms | 92.7 ms |
| C# Release JIT | 252-261 ms | 294.9 ms |
| **ratio** | **5.7x-7.5x** | **3.2x** |

`bench_ready.py` reported the CPU at **~1,105 MHz effective against a 2,304 MHz base —
48% of nominal**. That alone is most of the Rust arm's slowdown, and it is the likelier
dominant cause; the sleep is a second, unseparated confound. **The two were not isolated,
so this is not a characterisation of "a dirty machine"** — it is one badly-conditioned data
point, kept because of what it shows about the ratio.

**The Rust arm degraded far more than the C# arm** — roughly 2.4x against 1.15x. A
plausible reading is that the Rust arm is closer to core-clock-bound while the C# arm
spends proportionally more of its time in binding overhead and allocation that does not
scale with clock, but this was **not** tested and no cause is claimed.

The consequence that matters: **the ratio is not condition-invariant.** It is not enough to
say the absolute numbers need a clean machine; the multiple itself moves. It does not
change the decision — the threshold is >=2x (ROADMAP 10.3) and the gap clears it in both
states — and that is the useful form of the result: **the decision is robust to the
measurement conditions even though the multiple is not.** Anyone quoting "6x" should quote
the conditions with it.

This is also why `tools/bench_ready.py` now fails on battery power and reports the
effective clock: a cold-booted laptop on battery previously passed every check it made.

## Linux smoke test — ROADMAP §10.6.2 — PASSED

`spike-s0/Dockerfile.linux-smoke`, .NET 10 on Debian x86-64, first run, no fixes needed:

```
median 25.6 ms   p95 26.8 ms   min/max 24.8 / 26.8 ms   peak RSS 13.6 MB
checksum=0x75D522212143DBAA   failures=0   (counts identical to every Windows run)
```

§10.6.2's worry was that Windows flatters a Rust debugger, because `windows-rs` provides
`#[implement]` to build COM callback objects with and Linux has no COM runtime at all.
**The worry does not apply to this port: it never used `windows-rs`.** The four
`ICorDebugManagedCallback` vtables were hand-built from the start, so Linux ran the same
`callback.rs`, `com.rs`, `cordebug.rs` and `walker.rs` as Windows. Only `proc.rs` differs
(Toolhelp32 → `/proc/<pid>/maps`, `K32GetProcessMemoryInfo` → `VmHWM`), and none of it is
on the measured path.

Also confirmed on Linux: `libdbgshim.so` 9.0.661903 drives a .NET 10 target, same as the
Windows shim. The container needs `--cap-add=SYS_PTRACE --security-opt seccomp=unconfined`.

**This is a validity result, not a cross-platform benchmark.** The container runs on the
same Windows host under WSL2, so 25.6 ms and 35.0 ms are not measured on comparable
ground. And the C# arm was *not* built for Linux — its `.csproj` pins `win-x64` — so the
C#-vs-Rust ratio remains a Windows-only result. No cross-platform ratio is claimed.

Nothing requires `rustup target add`: the container compiles natively. Cross-compilation
targets (ROADMAP §10.8) are only needed to produce Linux/macOS binaries *from* Windows.

## Reproducing

```
python tools/bench_ready.py                      # must print CLEAN

dotnet build spike-s0/src/Debuggee
cargo build --release --manifest-path spike-s0/src/harness-rust/Cargo.toml
spike-s0/src/harness-rust/target/release/harness-rust.exe \
    spike-s0/src/Debuggee/bin/Debug/net10.0/Debuggee.exe 9 25 3000

tools/aot_publish.bat                            # C# NativeAOT arm (needs VsDevCmd)
spike-s0/src/Harness.CSharp/bin/Release/net10.0/win-x64/publish/Harness.CSharp.exe \
    spike-s0/src/Debuggee/bin/Debug/net10.0/Debuggee.exe 9 25 3000
```

Pass the debuggee path as an absolute path — the harnesses resolve it against their own
working directory, not the repo root.
