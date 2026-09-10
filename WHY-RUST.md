# Why Rust

**Decision: the engine is written in Rust.** Recorded 2026-08-30, on the evidence below.

This is the permanent record of the one decision that gated everything else. It exists so
that nobody — including us, in six months — has to reconstruct the reasoning from commit
messages, and so the decision can be *re-opened honestly* if its evidence stops holding.
The measurements themselves live in `spike-s0/RESULTS.md`; the process that produced them
is `ROADMAP.md` §10.

## The short version

1. On the operation this engine will spend its life doing, Rust was **25–31× faster than
   the C# configuration the plan actually specified**, and ~6× faster than the best C#
   configuration of any kind, at ~1/3 the memory.
2. The margin is an order of magnitude outside the band that would have kept C#. This was
   not a close call decided by benchmark hygiene.
3. Two beliefs the plan rested on were **falsified by the measurement**, both in the
   direction of favouring Rust. We had them backwards before we measured.

## What was measured

The workload is object-graph expansion at a breakpoint — attach to a running debuggee,
break, and materialize a 512-object graph through ICorDebug the way a watch window does.
It was chosen because it is what a debugger does constantly and because it is
FFI-saturated: thousands of small cross-boundary calls, which is precisely where languages
differ.

Every arm walked the identical graph in the identical order and agreed on an
order-sensitive checksum (`0x75D522212143DBAA`), with zero failed reads. No arm is fast
because it skipped work.

| Arm | median | peak RSS |
|---|---:|---:|
| C# NativeAOT — *the candidate the plan named* | 1095.8 ms | 54.3 MB |
| C# Release JIT | 252.2 ms | 65.4 MB |
| Rust release | 35.0 / 43.2 / 35.6 / 44.3 ms | ~20 MB |

Conditions: cold-booted machine verified by `tools/bench_ready.py` (this hardware is
hibernated constantly and hibernation moves timings by more than the decision threshold);
same debuggee binary throughout so only the harness varies; 25 breakpoint hits, 5 warmup
discarded.

All of it with Intel Turbo Boost disabled in BIOS (2.30 GHz base) — constant across every
arm, so no bias, but the absolute timings will not reproduce on a machine that boosts.

Re-measured later the same day while on battery *and* after a sleep, with the CPU at 48% of
nominal, the same binaries gave 92.7 ms and 294.9 ms — a **3.2×** ratio rather than
5.7–7.5×. The Rust arm degraded far more than the C# one (~2.4× against ~1.15×); the two
confounds were not isolated and no cause was established. So **the multiple is not a stable
property of the two languages** — the *decision* is stable, because the gap clears the ≥2×
threshold in both states. Quote the conditions along with the number
(`spike-s0/RESULTS.md`).

The pre-registered thresholds (`ROADMAP.md` §10.3) were written *before* the numbers
existed: within 20% → take C#; 20–100% → judgement call, default C#; **≥2× → Rust is
justified on evidence**. The result landed in the third row by a wide margin.

## Two things we had backwards

Recording these matters more than the headline, because they are the reason the decision
is trustworthy rather than merely favourable.

**1. NativeAOT was assumed to be the fast C#. It was 4.3× slower than JIT.**
The plan shortlisted "C# on ClrDebug + NativeAOT" partly because ClrDebug dispatches
vtable slots via `calli`, "which is what makes it NativeAOT-compatible". That is true, and
the AOT build is perfectly *correct* — same checksum. It is simply not fast: 1096 ms
against the JIT build's 252 ms. Dynamic PGO explains only ~25% of the JIT's lead, so that
is not the cause. The leading explanation — **not proven**, and confirming it means
decompiling ClrDebug's dispatch path — is that ClrDebug emits IL at runtime
(`DynamicMethod` appears 17 times in `ClrDebug.dll`), which NativeAOT cannot do, so a
slower fallback runs. AOT-*compatible* and AOT-*fast* were conflated.

**2. The workload was assumed to be IPC-bound, which would have made language choice
nearly irrelevant. It is not.**
An earlier reading — "~34.5 µs per value visit, essentially all ICorDebug round-trip" —
was recorded as measured support for the idea that our process is not where the time goes.
The Rust arm refutes it: the same call sites, in the same order, against the same
`mscordbi`, cost ~4.6 µs per visit. Anything ClrDebug adds underneath only moves the C#
number up. So the shared cross-process cost is bounded above by ≤4.6 µs per visit, and at
least ~86% of the C# JIT arm's time — ~97% of the AOT arm's — was client-side binding
overhead, not IPC.

That second point is the load-bearing one. The strongest argument *against* caring about
the engine language was that the bottleneck lives in someone else's process. On this
workload it does not.

## The argument that is not about speed

Speed is the evidence; it is not the whole reason.

ICorDebug objects are invalidated the moment the debuggee resumes. Every
`ICorDebugValue`, frame and chain held across a `Continue()` becomes garbage. Use-after-
continue is an entire bug class and the classic way debugger engines report confident
nonsense. Rust can tie handle lifetimes to a "stopped" token and turn that class into
compile errors. C# and C++ cannot.

This is not hypothetical here. Building the C# arm produced **two live instances of
exactly that class in a single session**, both of which compiled cleanly and failed at
runtime disguised as something else:

- COM wrappers held only in locals were collected, the RCW released, and the debugger
  silently detached — presenting as "no events ever arrive".
- `Continue()` called re-entrantly from inside a managed callback tore the debuggee down —
  presenting as an attach failure, with the process dying before `Main`.

Neither is a C# defect; both are protocol-state errors that a type system *could* have
refused to compile. That is the case for Rust, produced by the C# arm against itself.

**Honest limit on this argument: the Rust arm does not yet implement it.** `ComPtr` has no
lifetime parameter today, so use-after-continue is currently just as possible in the Rust
arm as in the C# one. The claim is that Rust *can* encode this and the alternatives
cannot — an available design, not a delivered one. It should be delivered early, or this
section is only a promise.

## What was rejected, and why

**C# on ClrDebug** — the serious contender, and the default going in. Rejected on the
measurement above. Worth recording what it got right: the ClrDebug API was *not* the risk.
~300 lines of first-draft debugger code produced one compile error, and every documented
behaviour held. The difficulty in this domain is ICorDebug's protocol, not the binding
layer — which is exactly why the spike had to isolate the binding layer to see it.

**Go** — ruled out before measuring. A debugger is hundreds of thousands of small FFI
calls, which is cgo's worst case: tens of nanoseconds per call against ~1 ns, plus
goroutine/thread handoffs, no COM support, and pointer rules hostile to holding native
handles and receiving callbacks on `mscordbi`'s threads. Go's real strengths do not touch
this bottleneck. The TypeScript-to-Go precedent does not transfer: that port was
line-by-line from an existing codebase over a large mutable cyclic graph, and neither
condition holds here.

**C++** — only worth it to reuse netcoredbg's engine, which was already declined for
architectural reasons.

## What this costs us, knowingly

- **We maintain the ICorDebug bindings ourselves.** There is no ClrDebug equivalent to
  lean on. The spike hand-declared ~20 interfaces; the full surface is several hundred.
- **Vtable correctness is ours to own.** A wrong slot is an indirect call to the wrong
  function, with no compiler to catch it. Mitigation, already in place: slot order is
  extracted mechanically from `cordebug.idl` / `cor.h` (`tools/idl_vtable.py`,
  `tools/idl_sig.py`), never typed from memory.
- **`unsafe` is unavoidable** and concentrated in the binding layer. The safety argument
  above only pays off if the safe layer above it is actually built.
- **A smaller ecosystem** for .NET metadata, PDBs and symbol formats than C# has.
- The offsetting factor, and the reason this is tractable at all: `cordebug.idl` is
  machine-readable, so binding generation is mechanical rather than archaeological.

The estimate said 5–8 days for the Rust arm. It took one session and was correct on its
first run, including the part flagged as highest-risk — `ICorDebugManagedCallback` as four
hand-built vtables that `mscordbi` calls into. That is one data point, not a trend, and it
was a *port* of an already-verified call sequence rather than an exploration.

## Cross-platform validation

The Linux smoke test ROADMAP §10.6.2 required as a validity condition **passed on the
first run**: `spike-s0/Dockerfile.linux-smoke`, .NET 10 on Debian x86-64.

```
median 25.6 ms   p95 26.8 ms   min/max 24.8 / 26.8 ms   peak RSS 13.6 MB
values=7669 objects=512 fields=4091 elements=3577 strings=2045 nulls=512
failures=0   checksum=0x75D522212143DBAA
```

Identical checksum to every Windows run. The point of the condition was that Windows
flatters a Rust debugger, because Windows has a real COM runtime and `windows-rs` supplies
`#[implement]` to build callback objects with. On Linux `libmscordbi.so` exposes COM-shaped
vtables with no COM runtime under them, and the callback vtable has to be hand-built.

**That worry turned out not to apply to this port at all: it never used `windows-rs`.** The
four `ICorDebugManagedCallback` vtables were hand-built from the start, so the Linux run
exercised the same `callback.rs`, `com.rs`, `cordebug.rs` and `walker.rs` that Windows
does. The only file that changed was `proc.rs` — Toolhelp32 becomes `/proc/<pid>/maps`, and
`K32GetProcessMemoryInfo` becomes `VmHWM` — and nothing in it is on the measured path. It
compiled for Linux with no warnings and ran correctly without a single fix.

**What this does and does not show.** It settles the validity condition: the hand-built
vtable approach works against `libmscordbi.so`, and the engine's core is genuinely portable
rather than Windows-shaped. It is *not* a cross-platform performance comparison — the
container runs on this same Windows host under WSL2, so 25.6 ms and 35.0 ms are not
measured on comparable ground and should not be read as "Linux is faster". Nor was the C#
arm built for Linux; its `.csproj` pins `win-x64`. The C#-vs-Rust ratio is established on
Windows only, and no cross-platform claim is made about it here.

## What would reverse this

Stated in advance, so the decision stays falsifiable:

- The measured gap turning out to be an artifact of our C# arm rather than of C# — for
  instance, if a hand-written `calli` binding layer (no ClrDebug) closed most of the ~6×.
  This was not tried; ClrDebug *is* the C# candidate the plan named, so it is what was
  measured, but "C# is slow here" is not the same claim as "ClrDebug is slow here".
- The binding-maintenance cost growing faster than the tooling absorbs it as the interface
  surface expands from ~20 to several hundred.
- The lifetime-safety argument never being delivered. If `Stopped<'_>` never ships, Rust's
  strongest non-performance advantage stays theoretical and the ledger looks different.

## The evaluator too (2026-09-10)

The one place this decision was expected to bend was Phase 3: `ROADMAP.md` §B assumed a
Roslyn front half, which is C#, and left open how a Rust engine would host it. It does
not need to. The expression the user types is ours to walk as an AST; the only IL worth
interpreting is IL that already exists in the debuggee; and Roslyn's one indispensable
role, knowing what C# parses to, is served offline as an oracle a Rust parser is diffed
against — the same method `difftest` applies to the engine. So the evaluator is Rust as
well, as two crates with a trait between them (`hexdbg/EVALUATOR.md`), and the ledger
above gains nothing on the cost side that it did not already carry.

## Where the evidence lives

| | |
|---|---|
| `spike-s0/RESULTS.md` | The measurements, method, and both falsified assumptions |
| `ROADMAP.md` §10 | The decision process, pre-registered thresholds, scope and validity conditions |
| `spike-s0/RUST-ARM.md` | The verified ICorDebug call sequence both arms implement |
| `spike-s0/src/harness-rust/` | The Rust arm |
| `spike-s0/src/Harness.CSharp/` | The C# arm |
| `spike-s0/Dockerfile.linux-smoke` | The Linux validation run |
