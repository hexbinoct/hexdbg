# The `Isa.IsSupported` family answered `false` for the runtime's own code -- built, measured, not merged (2026-11-02)

**Taken on 2026-12-11** (the user's decision): the patch is applied and in the engine -- **do not
apply it again**. What the whole suite, `cargo test` and `bench_web` said with it in is in
`hexdbg/EVALUATOR.md` (the `IsHardwareAccelerated` entry, "Extended to the `Isa.IsSupported`
family") and at the top of `NEXT.md`; everything below is as written on 2026-11-02.

Handoff item 4 (NEXT.md, the Mac's list item 4) is **the user's call**, so this is parked, not
landed. `f49151a` answers `Vector*.IsHardwareAccelerated` `false` when the runtime's own code
asks (a module beside `System.Private.CoreLib` that is not the user's), so CoreLib takes the
branch it takes under `DOTNET_EnableHWIntrinsic=0`; it left `Sse2.IsSupported`,
`Popcnt.X64.IsSupported`, `AdvSimd.Arm64.IsSupported`, ... out, on the worry that "an ISA branch
can end in `PlatformNotSupportedException` where a scalar one does not" (EVALUATOR.md §8, the
`IsHardwareAccelerated` entry). The counter-argument NEXT.md recorded: `EnableHWIntrinsic=0`
turns those off too and the framework must still work.

`isa-issupported.patch` (against `9acadca`): one arm in `eval/memory.rs` `jit_intrinsic` --
`get_IsSupported` of any class under `System.Runtime.Intrinsics.{X86,Arm,Wasm,LoongArch,RISCV}.`
is the same `JitIntrinsic::NotHardwareAccelerated`, so the same asker rule applies (`false` only
when the nearest frame that is not the getter is runtime code) -- and a test,
`tests/isa_supported.rs`.

## Measured (linux-x64, .NET 10.0.13)

- **Found by:** `HttpContext.Request.Headers.Count` at an ASP.NET controller stop
  (`difftest/tools/bench_web.py`) makes four calls in the program, two of them
  `Popcnt.X64.get_IsSupported` and `Popcnt.X64.PopCount` (Kestrel's header count is
  `BitOperations.PopCount` of a bit field; CoreLib asks).
- **bench_web, ms (median of 7), same answers:** `HttpContext.Request.Headers.Count` 13.0 ->
  **2.9** (netcoredbg 9.8); `Request.Headers.Any()` 16.7 -> **6.1** (sharpdbg 6.6); the rest
  unchanged within noise.
- **`cargo test --release`:** 620 of 620 with it, plus the new test (621).
- **The new test fails with the change off:** under `funcEval: never`,
  `System.Numerics.BitOperations.PopCount(7UL)` was refused at
  `Popcnt.X64.get_IsSupported` ("calls itself ... a placeholder"); with it, `3` (and
  `PopCount(0xF0F0UL)` `8`). `Popcnt.X64.IsSupported` typed by the user stays `true` (made).
- **difftest with it:** `linq`, `collections`, `enumerators`, `members`, `generics`, `graphs`,
  `nc-evaluate` all green, nothing re-opened. The whole suite was not run with it.
- **Not measured:** arm64 (the Mac), where `AdvSimd.Arm64.IsSupported` is what `Headers.Count`'s
  watch read offered on Jellyfin; Jellyfin itself; any `PlatformNotSupportedException` path --
  none was met, which is evidence of absence only for the code these runs reached.

## Taking it

```
git apply wip/isa-issupported-2026-11-02/isa-issupported.patch
cd hexdbg && cargo build --release && cargo test --release
```

then the whole suite, EVALUATOR.md's `IsHardwareAccelerated` entry rewritten to cover the family
(its "is **not** answered" sentence), and the Mac's run.
