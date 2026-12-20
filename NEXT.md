# Resume here

## ON THE MAC, NEXT SESSION -- do this first, unprompted (written 2026-12-11 on Windows)

Windows and linux-x64 have both run on the new sharpdbg pin; the Mac has not. When a session
opens on the Mac (osx-arm64), do these in order without waiting to be asked:

1. **Install a .NET 11 SDK beside the .NET 10 one** (sharpdbg targets .NET 11 since
   2026-11-06). Without it step 2 fails with NETSDK1045 and the suite diffs the *September*
   sharpdbg: about a thousand false red rows. Do not delete the root `global.json`.
2. `git pull`, then `python tools/get_sharpdbg.py` (expect pin `c726bb2`).
3. `cd hexdbg && cargo build --release`, then `cargo test --release --no-fail-fast`.
4. Move the old archive aside (`captures-osx-arm64` -> `captures-osx-arm64-<date>-dir`), then run
   the whole suite with `--dump captures-osx-arm64`. Expect rows Linux and Windows did not show
   wherever a value differs by platform or by arm64: the outermost-escalation offer names at the
   Mac's own paths (as Windows had, `graphs`/`usings`), anything that named `Lzcnt` or another
   x64 intrinsic, decompiled line numbers on runtime frames. If a no-JMC stepping scenario times
   out on sharpdbg's first step (its cold decompile), re-run that scenario alone before
   recording anything. Triage per class, one cause one note one verdict.
5. `cd vscode-smoke && npm test`.
6. Pack `captures-osx-arm64.zip`. Then the **prune of stale entries from all three archives**
   can happen: the user carries `difftest/captures-win-x64.zip` (packed 2026-12-11 on Windows)
   and `captures-linux-x64.zip` to the Mac; unzip both into `difftest/` and prune over the three.
7. Write a "Mac session" section here and push.

**Steps 1 to 6's pack done 2026-12-20** (the section below): the culture class settled by a
re-dump without `LANG`, the archive 46 of 46 and packed. **The prune is held**: the carried
linux-x64 zip predates `IsSupported`; it needs a linux-x64 re-dump first. Step 7 (push) is the user's.

## Easy install for a new user, 2026-12-20 (Mac) -- and what Windows and Linux still owe

The README's Getting started was build-it-yourself with a dbgshim step that had no command,
so a new user stalled there. Now:

- **`tools/get_dbgshim.py`** fetches `Microsoft.Diagnostics.DbgShim.<rid>` **9.0.661903** (the
  version every test has run with), checks a pinned SHA-512 per rid, and unpacks it into the
  NuGet cache where `dotnet restore` would (hexdbg, the extension bundle and
  `package_release.py` all look there). All six rids fetched and hash-checked against
  nuget.org; win-x64, linux-x64 and osx-arm64 byte-identical to the cached copies the tests
  used. Uses certifi or `/etc/ssl/cert.pem` when Python has no CA roots (python.org's macOS
  build), as `get_netcoredbg.py` does.
- **`npm run package` and `package_release.py` take the pinned version and run the fetcher
  when it is missing.** Found doing it: **dbgshim 10.0.750501 is published** (it reached this
  Mac's NuGet cache 2026-12-20, with sharpdbg's build), and the bundle sorted versions
  numerically, so a `.vsix` built that day would have shipped the untested 10.0. hexdbg itself
  sorts version folders as *text* ("9.0..." > "10.0..."), which keeps 9.0 -- now said in
  `shim.rs`'s comments instead of "newest first". Taking 10.x is a decision: harness first.
- The bundle's and archive's notices name the package and version, not the path they were
  copied from (a build machine's home folder would have gone into a public release).
- **README Getting started**: prerequisites, four commands each for macOS/Linux and Windows
  (PowerShell), the `.vsix` names, "Install from VSIX..." when `code` is not on PATH, and
  choosing hexdbg if F5 offers several debuggers (that prompt is expected with Microsoft's C#
  extension installed, **not measured**).
- **`.github/workflows/release.yml`**: on a `v*` tag or by hand, builds on ubuntu-24.04,
  ubuntu-24.04-arm, macos-15 and windows-2025, runs `package_release.py --check`, packages the
  `.vsix`, and attaches everything to a **draft** release.

**v0.1.0 is published, as a pre-release (2026-12-20).** The repo went public, Actions was
switched on (it had been disabled on the repo), and the tag's push did not start the workflow
(Actions was off then), so it was run by hand on the tag: all four package jobs and the draft
passed on the first run, eight files. The CI-built `hexdbg-darwin-arm64.vsix`'s bin (hexdbg
sha256 `1d1c03e5...`) passed the extension test **22/22** in the fresh clone's VS Code; the
Linux and Windows `.vsix` have been built and `--check`ed on CI but never installed and run.
The README now leads with the download; building from source is its second section. A
pre-release is not GitHub's "Latest", so link `/releases` or the tag, never `/releases/latest`.

**Measured on the Mac, from a fresh clone of GitHub main** (empty HOME, so no NuGet or npm
cache; Rust and .NET installed): `cargo build --release`, `npm install`, `npm run package`
fetched dbgshim by itself and made `hexdbg-darwin-arm64.vsix` (3.4 MB, dbgshim 9.0.661903);
the `.vsix` installed into a clean VS Code 1.138; the extension's own test against the
bundled build **22/22** (F5 with no launch.json builds and stops, the build task, the process
list, a pipeTransport session, debugServer); `package_release.py --check` launched Basics
with only the archive's dbgshim. Two things about *this* Mac, not a user's: a VS Code started
with an empty HOME stalls on a keychain dialog (answer Cancel; the F5 test then ran with the
real HOME), and VS Code takes the login shell's PATH, whose `dotnet` here is
`/usr/local/share/dotnet` with SDK 8 only -- the test gave it a `ZDOTDIR` profile with
`~/.dotnet` first. A user who installs .NET 10 with Microsoft's installer has it there.

**On Windows and on Linux, next session there** (not run on either). First, the released
`.vsix` from the v0.1.0 page: install it, F5 in a real project (step 4 below) -- that is what a
user gets. Then the source path:
1. `git pull`; from a fresh clone if possible, or with dbgshim moved out of the NuGet cache:
   `cd hexdbg && cargo build --release`, `cd ../vscode-extension && npm install && npm run
   package` -- dbgshim must arrive by itself (`win-x64` / `linux-x64`).
2. `code --install-extension` the `.vsix` (PowerShell: `(Get-Item hexdbg-*.vsix).FullName`).
3. `$env:HEXDBG_ADAPTER=""; npm test` (Linux: `HEXDBG_ADAPTER= xvfb-run -a npm test`) -- the
   bundled build through F5. Then `python tools/package_release.py --check`.
4. Open a real project folder in the installed VS Code, with Microsoft's C# extension also
   installed, and press F5: record whether VS Code asks which debugger, and fix the README if
   what it says is wrong.

The extension itself is the same JavaScript everywhere; the `.vsix` is per platform only
because it carries the native adapter and dbgshim. Platform differences are the adapter's
(FEATURES.md): the integrated-terminal console, attaching to a process paused at startup,
child processes, the real exit code, the SIGKILL watchdog and `pickRemoteProcess`'s far side
are Linux and macOS only.

## Mac session, 2026-12-20 (osx-arm64) -- start here

`main` at `19ae2d7`, pulled by the user. Runtime here 10.0.11 (`~/.dotnet`; the PATH `dotnet`
is still the 8.0 one). Steps 1 to 5 of the list above, run by an agent while the user was in
another discussion; no timings taken.

- **.NET 11 SDK 11.0.101 installed** beside 10.0.400 in `~/.dotnet` (`dotnet-install.sh
  --channel 11.0`; it brings runtimes 11.0.1 and ASP.NET 11.0.1). The repo root still resolves
  SDK 10.0.400 (`global.json` untouched). `get_sharpdbg.py` built sharpdbg `c726bb2`
  (`net11.0`, no NETSDK1045).
- **`cargo test --release --no-fail-fast`: 641 passed, 0 failed, 1 ignored** (the
  `compiler_sweep` one). Linux runs 650: the 9 are Linux-only tests (`inherited.rs` 4,
  `launch_failures.rs` 4, `children.rs`' `/proc` one). No Mac failure on record any more.
- **Whole suite live, new sharpdbg, `--dump captures-osx-arm64`: 43 of 46** (19 min). The old
  archive is `difftest/captures-osx-arm64-2026-11-01-dir`. Of the three classes NEXT.md
  predicted, **only one showed**: no outermost-escalation offer re-opened (`graphs` and `usings`'
  hexdbg rows matched the Linux entries: the Mac stops at Linux's walls, not Windows'), and
  nothing named an x64 or arm64 intrinsic.
  - `nc-nojmcasyncstepping` (11), sharpdbg, steps 7 to 9 and 12: decompiled lines on runtime
    frames, the Mac's own values (`ExecutionContext.cs` 174:3 where linux-x64 reads 168:4;
    `RunOrScheduleAction` 485 where Linux reads 470). `gap` on sharpdbg, the Mac twin of the
    2026-12-10 Linux entries, one note. No first-step timeout this time.
  - **Left open, the user's call -- the debuggee's culture.** `linq` (4 rows, sharpdbg and
    hexdbg-always each: `dates.Select(d => d).Last()`, `trips.Select(t => t.Start).First()` /
    `.Last()`, `trips.Select(t => t.Start.AddDays(1)).First()`) and `usings` (`touched`,
    sharpdbg and hexdbg-always, 1 each). netcoredbg is `<absent>` / `{System.DateTime}` as
    recorded; the other arm now writes `'1/2/2026 12:00:00\u202fAM'` and
    `'12/31/9999 11:59:59\u202fPM'` (en-US) where the Mac's entries hold
    `'02/01/2026 12:00:00\u202fAM'` and `'31/12/9999 11:59:59\u202fPM'` (en-PK). **Cause, measured:
    the debuggee takes its culture from `LANG`**; this session's shell has `LANG=en_US.UTF-8`,
    and with `LANG` unset .NET falls back to macOS's `AppleLocale` (`en_US@rg=pkzzzz`, so
    en-PK). A probe program printed `en-US | 1/2/2026` with `LANG=en_US.UTF-8` and
    `en-PK | 02/01/2026` with it unset; `linq` and `usings` re-run with `env -u LANG -u LC_ALL`
    (dumped to a scratch directory, not the archive) are **green**. Nothing is wrong in any
    arm: the earlier Mac sessions simply ran without `LANG`. Ways: (a) record the en-US values
    as a second Mac shape under the existing culture notes (`gap` on netcoredbg); (b) re-dump
    those two scenarios with `LANG` unset so the archive matches the recorded en-PK entries;
    (c) have the harness pin the corpus's culture (`LANG`, or invariant as the engine tests
    already do since 2026-11-01), which retires the per-platform culture entries on every box
    and re-opens them once. Not done: the user's call. Until then the archive re-diffs 44 of 46.
- `test_diffing`: 227 controls pass.
- **vscode-smoke 244 of 244** (the portable VS Code 1.138.0 already unpacked; about a minute).

- **Culture: (b), the user's decision.** `linq` and `usings` re-dumped into
  `captures-osx-arm64` with `env -u LANG -u LC_ALL -u LC_CTYPE`: both green. The whole archive
  re-diffs **46 of 46** (`--from-dump`). **Run the Mac suite without `LANG`** until (c) is
  decided: the shell that starts a run silently picks the debuggee's culture. (c) stays open --
  pin the corpus's culture in the harness; re-opens the culture entries on every box once.
- **Packed `captures-osx-arm64.zip`** (46 scenarios, 248 files, all taken 2026-12-20); the
  previous generation kept as `captures-osx-arm64-2026-11-01.zip`.
- **The three-archive prune: not done, and must not be from these zips.** The carried
  `captures-win-x64.zip` is current (taken 2026-12-11 10:02 on `3e00e43`, after `IsSupported`).
  The carried `captures-linux-x64.zip` is **not**: taken 2026-12-11 05:40, before `e268e83`
  (the Windows section above says so), so it still holds the old `IsSupported` answers and a
  prune over it would match the very entries that change made stale and report success.
  Neither zip unpacked here.

- **Registers, for hexdbg-ui -- integrated (`5463217`).** A `Registers` scope per frame
  (`presentationHint: "registers"`), opt-in by the preference setting `showRegisters`, off by
  default (`engine/src/registers.rs`; CONFIGURATION.md, DESIGN.md §4, FEATURES.md). The leaf: every
  general register, flags as bits, full 128-bit vectors (from `GetThreadContext`; `GetRegisters`
  gives only their low 64). A caller: `Registers (partial)`, `hexdbgPartial: true`, cut **by the
  ABI** (arm64 pc, sp, fp, x19-x28), because **`GetRegistersAvailable` cannot say** -- measured on
  arm64 it answers all-ones for leaf and caller alike, and a caller's x0-x18 came back equal to the
  leaf's. Read-only (`setVariable` refused). **x64 built from the runtime source, unit-tested, not
  run live**: the Linux or Windows box runs `engine/tests/registers.rs` once (`DT_CONTEXT`
  offsets: ContextFlags 0x30, EFlags 0x44, Xmm0 0x1a0, size 0x4d0). Gates on this box after the
  merge: `cargo test --release` **649 passed, 0 failed**; the whole suite **46 of 46, nothing to
  triage** (off is byte-identical) and re-dumped into `captures-osx-arm64`; `test_diffing` pass;
  vscode-smoke **244 of 244**.
- **Five DAP gaps hexdbg-ui's client found -- integrated (`c977680`, `ace19c9`, `d42fb9e`, seam
  `e639680`).** (1) **A launched program outlived its adapter** on stdin EOF, SIGTERM and SIGKILL
  (measured: all three left it running, suspended). Now EOF/TERM/INT/HUP inject a `disconnect`
  (`hexdbg.hangup`, `engine/src/lifeline.rs`: handlers, not a blocked mask, which the debuggee
  would inherit), so a launch is terminated and an attach detached; SIGKILL is answered by
  `hexdbg --watchdog PID IDENTITY` (`crates/hexdbg/src/watchdog.rs`: a pipe only the adapter
  writes; kills only a pid whose start time still matches). Gone in 0.02-0.07 s. `PR_SET_PDEATHSIG`
  rejected: dbgshim forks inside the PAL with no hook, it fires on the forking thread, Linux only.
  hexdbg now sends the DAP `process` event (it never did). **Not done:** Windows beyond EOF
  (CTRL_CLOSE; a Job Object would be its watchdog); an attached program under a SIGKILLed adapter
  stays stopped; `noDebug` and child sessions have no watchdog. (2) **`evaluateName`** on every row
  with a C# spelling (`Source::evaluate_name`), none on Raw View, Static members, proxy rows, a
  qualified base member; `engine/tests/evaluate_names.rs` reads back ~1,190 rows in eleven trees.
  **difftest is blind to it** (`capture.py` keeps evaluateName on exception details only): that
  test is its gate. (3) `evaluate`'s memoryReference: **not reproduced** -- a local already has it;
  only computed values have none. A test pins it. (4) **One address spelling**, `0x` + lowercase,
  unpadded, everywhere (only `disassemble` padded). (5) `evaluate`'s `null` counts now absent.
  Gates after the merge: `cargo test --release` **663 passed, 0 failed**; suite **46 of 46, nothing
  to triage**; `test_diffing` pass; vscode-smoke **244 of 244**; hexdbg-ui's live tests 3 + 5 + 3,
  its `known_gap_kill...` now passing. Run under `caffeinate -i` (the Mac slept through an
  earlier chain).
- **A harness gap, not new: hexdbg's preferences are not pinned.** The hexdbg arm always sends
  `funcEval` (`adapters.py`), but every other preference (`showCompilerGeneratedMembers`,
  `throwTypeFormat`, ..., now `showRegisters`) follows whatever `~/.config/hexdbg/settings.json`
  (`%APPDATA%\hexdbg\settings.json`) a box has. None exists on this Mac. Fix: point the arm at an
  empty settings file, or send every preference's default. Not done.

**Next, for this box:** nothing of the checklist left but the prune, which waits on a
linux-x64 re-dump on current `main` (the cloud box); then carry that zip here, unzip it and
`captures-win-x64.zip` into `difftest/`, and prune over the three. Nothing was pushed.

## Windows session, 2026-12-11 (win-x64) -- start here

`main` at `3e00e43` (the cloud's `Isa.IsSupported` commit), pulled. Item 1 of the list below,
for this box: done. Runtime here 10.0.1. Box not freshly booted and on battery
(`tools/bench_ready.py`: DIRTY, 41 resumes): no timings taken.

- **.NET 11 SDK 11.0.101 installed** beside 10.0.101 (winget, `Microsoft.DotNet.SDK.11`; it
  brings runtime 11.0.1). The repo root still resolves SDK 10.0.101 (`global.json`).
  `get_sharpdbg.py` built sharpdbg `c726bb2`.
- **Option 1 confirmed on Windows, before the re-pin's run**: the 2026-11-13 archive
  (`captures-win-x64-2026-11-13-dir` now) re-diffs to exactly the 5 predicted
  `nc-nojmcasyncstepping` rows, plus 2 `nc-variables` rows (`varNullableDouble = testClass`,
  the refusal entries this morning's nullable-target change retired: that archive is the old
  engine's). Nothing under `_ipForWatsonBuckets` re-opened.
- **`cargo test --release --no-fail-fast`: 629 passed, 1 failed, 1 ignored** (Linux runs 650;
  the difference is the unix-only tests). The failure is the recorded
  `preloaded::a_null_from_an_uninitialised_static...` (10.0.1 has `EqualityComparer<int>.Default`
  initialised at the stop). **`funceval_dispatch::a_value_type_named_by_a_typedef...` passes
  now**: of the two Windows failures on record, one is left. Not traced which commit fixed it;
  outermost escalation is the likely one (the 2026-11-13 note put it on the replay limit).
- **Whole suite live, new sharpdbg: 42 of 46**, then **46 of 46** after 4 rows in 3 classes and
  one re-run. The re-pin's judgements hold on Windows: no sharpdbg row re-opened but the two
  below.
  - `graphs` (2, `ReflectedTypeInternal` under `TargetSite`/`_exceptionMethod`) and `usings` (1,
    `touched`), hexdbg onRequest: the offer now names `RuntimeType.ToString` /
    `DateTime.ToString`, where on Windows it named `RuntimeType.get_Cache` /
    `TextInfo.ToLowerAsciiInvariant`. The outermost-escalation offer class, at Windows' own
    paths; `expected`, the Linux note's Windows twin.
  - `nc-srcbreakpointresolve` (1), sharpdbg: the breakpoint set by `PROGRAM.CS` (Windows-only
    spelling, `capture.py`) binds at line 60 on all three; sharpdbg's response names the source
    as the client spelled it (`DebugAdapter.cs`, `Path.GetFileName(source.FilePath)`), the others
    the PDB's document. `expected`.
  - `nc-nojmcasyncstepping` (5), sharpdbg's step 7 got no stop in 30 s: the recorded cold
    decompile class. Re-run alone, green; nothing recorded; the scenario re-dumped.
  - `captures-win-x64` is the new archive (46 scenarios, re-diffs 46 of 46), packed as
    `difftest/captures-win-x64.zip` (0.5 MB, gitignored; the user carries it to the other boxes
    for the prune). `test_diffing`: 227 controls pass.
- **vscode-smoke 217 of 217** (`terminal`, `children` not run on Windows, as designed); the
  first clean Windows run. Before the fix 216 of 218, both the test's:
  - `attach`: attach by `processName` is refused on Windows by design (`engine/src/procs.rs`),
    the wait for a stop timed out, and `finally`'s `rmSync` of the copy (still held by the
    killed program) threw over that timeout, so the report showed EPERM. The by-name block now
    checks the refusal on win32 (the adapter's response names `processId`).
  - `sourcemap`: its three checks pass (the frame's `e:\Temp\...` path; the 2026-11-13 drive-letter
    fix holds); its cleanup hit ENOTEMPTY while VS Code still had the mapped copy open. Retried.
- **Unpacked `captures-linux-x64.zip`** (2026-12-11 05:40, before the `IsSupported` change) to
  `difftest/captures-linux-x64`. `crossdiff captures-linux-x64 captures-win-x64`, read only:
  **463 untriaged platform rows in 30 pairings** (Watson fields, `ConcurrentDictionary`
  internals, culture text, CoreLib frame lines; the runtimes differ, 10.0.1 against 10.0.13).
  Not triaged: the platform axis was last triaged in September and is its own piece of work.

**Next, for this box:** the Mac's turn (the list below, item 1); then the prune from all three
archives; the platform-axis triage above if the user wants it; and the user's calls, below.

## Cloud session, 2026-12-11 (linux-x64) -- start here

The 2026-12-10 section below is the state this continues; its block about the .NET 11 SDK
still applies to every machine.

**Done, later the same day: the `Isa.IsSupported` family is in** (the user's decision;
`wip/isa-issupported-2026-11-02`, marked taken; `EVALUATOR.md`, the `IsHardwareAccelerated`
entry). `cargo test --release` **650 passed** (two tests moved one wall on); whole suite live,
6 rows re-opened in four scenarios, judged in two classes, **46 of 46**. `bench_web`:
`Headers.Count` 12.3 -> **3.7** ms, `Headers.Any()` 12.1 -> **3.6** -- hexdbg is now the fastest
arm on both. **`FriendlyName` got slower, 6.5 -> 8.7**: it now makes `SetErrNo` at the leaf and
then `get_FriendlyName` whole, the leaf-call case below, now on two rows. vscode-smoke not run
(nothing under `crates/hexdbg` changed). Not run on the Mac (arm64: `AdvSimd.Arm64.IsSupported`
is the getter there).

**Done: the one wrong refusal the sharpdbg re-pin exposed.** `double? d = testClass` (a type
with `implicit operator int`) was refused by hexdbg; C# accepts it and stores 12 (compiled and
run, .NET 10 SDK; `int?`, `long?`, `decimal?` targets too). `eval/conversion.rs` `standard()`
now knows C#'s implicit nullable conversions (10.2.6: `S` to `T?`, `S?` to `T?`).
`EVALUATOR.md`, "Extended 2026-12-11: a nullable target". `cargo test --release` **649 passed**,
0 failed; `nc-variables` re-opened exactly that set's five rows under each hexdbg arm, judged
`gap` on netcoredbg (it refuses with `''`), and the two refusal entries they retired were
removed. The binder's other uses of `standard()` (better conversion target, an operand's
operator) now answer `T?` as C# does; the whole suite live afterwards: **46 of 46 green**,
nothing else moved. Not run: vscode-smoke (nothing under `crates/hexdbg` changed).

**Looked at, not built -- a decision for the user: the leaf call made twice.** With outermost
escalation, a method with no IL (an FCall or P/Invoke) is still made *at the leaf* in its own
round, and a later round can then make an enclosing frame whole, which runs that leaf again
inside it. `Environment.MachineName` is the measured case: `Interop.Sys.SetErrNo`, then
`get_MachineName` whole (5.0 ms where one call would be ~3). Every such leaf seen so far is
read-only (the prototype's count: 105 enclosed leaves in seven scenarios, all FCalls and
intrinsics) or harmless (`SetErrNo` sets `errno` to 0). Two ways:
- **(a) Leave it.** The cost is time; a leaf with an effect would repeat its effect, and none
  has been seen.
- **(b) Offer a P/Invoke leaf outward first**: where an enclosing frame is eligible, make that
  frame whole instead of the leaf; make the leaf only when none is. FCalls and intrinsics stay
  leaves (they are the read-only bulk; escalating them would turn most property reads into whole
  calls). This needs a new fallback in `Memory::escalate` -- "nothing outward was taken, so
  make the leaf after all" -- which today ends in a refusal; not designed in detail.
Recommendation: (a) until a P/Invoke with a visible effect shows up in a measurement; (b) is
the shape of the fix if one does. **Weigh it again after the `IsSupported` change:** that change
exposed the same case on `FriendlyName` (6.5 -> 8.7 ms), so (b) would now win back time on two
`bench_web` rows (`MachineName` ~5 -> ~3, `FriendlyName` ~8.7 -> ~4), still with no effect seen.

**Next, in order** (the 2026-12-10 list, with item 2's first half done):
1. The other two machines (the 2026-12-10 block): .NET 11 SDK, `get_sharpdbg.py`, the suite,
   `cargo test`, vscode-smoke; triage what is per platform; then prune stale entries from all
   three archives.
2. The user: the sixteen sharpdbg drafts (file or drop); whether to build the other three
   "sharpdbg is ahead" items (CS-coded diagnostics in a refused set, a tuple's value text,
   the innermost exception's message) -- all presentation choices, none a wrong answer; the
   leaf-call decision above.
3. The user's open calls, unchanged (2026-12-10 list, item 3).
4. ~~The `Headers` rows on `bench_web`~~ **Done the same day: the user took the patch** (above).
   As written before: the `Headers` rows (12 ms against sharpdbg's 5) **are the `Isa.IsSupported`
   decision, not a separate item** (traced 2026-12-11): each evaluation still makes
   `Popcnt.X64.get_IsSupported` and `Popcnt.X64.PopCount` in the program, two round trips, as
   on 2026-11-02. `wip/isa-issupported-2026-11-02/isa-issupported.patch` still applies cleanly
   to this tree (`git apply --check`, 2026-12-11); its measurement then was `Headers.Count`
   13.0 -> 2.9 ms and `Headers.Any()` 16.7 -> 6.1, same answers. Taking it would make hexdbg
   the fastest arm on both rows. The user's call, as recorded; after taking it, run the whole
   suite (only seven scenarios ran with it) and `cargo test`.

## Cloud session, 2026-12-10 (linux-x64) -- start here

Three things were done this day, all on the user's decisions: the pointer rules (option 1) and
a fresh comparison, both merged to `main` (`53f12b6`); and then -- **read this block first** --
the sharpdbg re-pin and outermost escalation, **merged to `main` on 2026-12-11 at the user's
word** (fast-forward) -- so every machine that pulls needs the .NET 11 SDK first. The 2026-11-13 sections below are the state this
continues.

**EVERY MACHINE, BEFORE ITS NEXT SUITE RUN: install a .NET 11 SDK beside the .NET 10 one, then
`python tools/get_sharpdbg.py`.** sharpdbg upstream has targeted .NET 11 since 2026-11-06 and
the pin is now `c726bb2` (2026-12-07). Without the SDK the fetch fails with NETSDK1045 and the
box goes on diffing the *September* sharpdbg against judgements written for December's: about
a thousand rows red, none of them real. The root `global.json` (new) keeps the corpus on a
.NET 10 compiler; do not delete it. `CLAUDE.md` says the same. Here the SDK is 11.0.101,
installed by `.claude/hooks/session-start.sh`.

**The sharpdbg re-pin (`293d77f` -> `c726bb2`, 142 commits).** 989 rows re-opened in its
pairing and 2 in its self-check, in 22 scenarios; all judged, as entries, in 65 causes (851
`gap`, 198 `expected`; no rule added). `difftest/README.md`, "sharpdbg `c726bb2`: 142 commits,
and what they moved" is the record; do not re-derive it.
- Fixed upstream: `setVariable` (Roslyn-compiled, so refusals carry CS codes and user-defined
  conversions work), hit counts, logpoints, `modules`, `breakpointLocations`, `gotoTargets`,
  breakpoints bound by path (`nc-srcbreakpointresolve` walks its chain for the first time),
  `DebuggerDisplay` (its own parser), `RootHidden` on objects, inner exceptions, an evaluation
  timeout. Capabilities 8 -> 14. About twice as fast as the September build.
- **Sixteen new sharpdbg defects, drafted in `difftest/upstream-drafts-2026-12-10.md`, not
  filed** (the user files them). Shorter than the earlier drafts: no standalone repro was
  written or run, each "Actual" is the scenario capture's, each cause was read from source.
  The worst: (j) a `setVariable` through a user-defined conversion writes 254 for an `sbyte`
  -2 and answers success; (m) a throwing `DebuggerTypeProxy` constructor fails the whole
  `variables` request; (o) a breakpoint verified in a function nobody calls.
- **Where sharpdbg is now ahead of hexdbg** (hexdbg backlog, the user's call which):
  `varNullableDouble = testClass` (a `double?` from a type with `op_Implicit : int`; C#
  accepts, hexdbg refuses -- a user-defined conversion followed by a lift is not tried);
  compiler diagnostics in a refused set where hexdbg uses its own words; a tuple rendered
  `(10, "ten")` where hexdbg shows `{(10, ten)}`; `exceptionInfo.description` carrying the
  innermost exception's message.
- **Judgement calls the user may want to reverse** (one note each): decompiled locations on
  runtime frames and the `SerializationWatsonBuckets` type, both `gap` on sharpdbg; a static
  named through a struct's reference in `setVariable` (sharpdbg refuses with CS0176),
  `expected`; `RootHidden` on a scalar, `gap` on sharpdbg. The README lists them.
- "A netcoredbg async step lost" (README, the 0.1.17 section) is not supported at this pin:
  sharpdbg now runs to the breakpoint as netcoredbg and hexdbg do. The ten rows still at that
  step were re-noted as stack shape and left `gap`.
- **7,366 stale entries on this platform, not pruned** (5,352 before). Prune only from all
  three archives, after the other two machines have run the new pin.
- **Not tested:** `tools/ci_local.Dockerfile` and `.github/workflows/difftest.yml` were given
  the .NET 11 SDK by edit; neither the image nor the workflow has run.
- Three agents did the triage by scenario group; the stores' notes are theirs, read and
  committed by the session, eleven `nc-variables` notes and fourteen others re-written by hand.

**Outermost escalation: variant B is in** (`hexdbg/EVALUATOR.md`, "Taken 2026-12-10: outermost
escalation"; `wip/outermost-escalation-2026-11-02/README.md` is the measurement it was chosen
on -- **do not apply either patch again**). `cargo test --release --no-fail-fast` 647 passed,
1 ignored. vscode-smoke 244 of 244. Suite: 328 rows re-opened in six scenarios (323 offers
renamed, `expected`; 5 `always` rows newly answered, the rendering class), no wrong answer.
`bench_web`: `HttpPort` 9.3 -> 3.9 ms, `Headers.First().Key` 15.5 -> 8.1, `MachineName` 8.4 ->
5.0, `FriendlyName` 8.0 -> 6.5; **the reference-count leak is gone** (1 -> 1).
- Left: a *leaf* call later enclosed by an escalated frame is still made twice
  (`MachineName`: `SetErrNo`, then `get_MachineName`); the refused `Where(..).Count()` still
  costs an enumeration; the listing case in the prototype's README.
- **Windows and the Mac have not run with it.** Expect the same two classes of re-opened rows
  (the offer's name; `{Void}` under `always`) at whatever paths those platforms list, and the
  Windows `cargo test` failures already recorded.

**Measured with both in (linux-x64, .NET 10.0.13):** whole suite live **46 of 46**; the dump
re-diffs 46 of 46; `test_diffing` 227 controls pass. `hexdbg/COMPARISON.md`, "Again the same
evening", has the efficiency and call tables: hexdbg ahead on every corpus row (by less: the
new sharpdbg is faster), sharpdbg the fastest arm on five of the eight call rows, hexdbg the
only arm that answers all eight.

**Next, in order:**
1. The other two machines: .NET 11 SDK, `get_sharpdbg.py`, `cargo build --release`, the suite,
   `cargo test`, vscode-smoke. Triage what is per platform (decompiled lines on runtime frames
   follow CoreLib's IL; the first no-JMC step is slow while sharpdbg decompiles into a cold
   `SharpIdeSymbolCache` -- re-run that scenario alone before recording anything). On Windows
   also the option-1 re-diff below. Then prune stale entries from all three archives.
2. The user: file or drop the sixteen sharpdbg drafts and the earlier ones; which of the four
   "sharpdbg is ahead" items to build (the `double?` conversion is the one that is a wrong
   refusal).
3. The user's open calls, unchanged: `Isa.IsSupported`, the "returned" rows, the
   interface-typed receiver (2026-11-02 list, item 1 less outermost escalation), `params`
   decisions A and B and the `Unsafe.Add` confirmation, the two Windows `cargo test` failures.
4. The `Headers` rows on `bench_web` (12 ms against sharpdbg's 5) and the leaf-call case above
   are where hexdbg's call path is now measurably behind; not started.

*Earlier the same day, as written then (branch `claude/tender-fermi-3bhv0i`, off `main` at
`3a67256`):*

**The pointer rules are decided: option 1 (the user, 2026-12-10), and applied.** No rule judges
a pointer-sized row whose two sides differ in width; such a row is an entry keyed on the two
width classes (`difftest/README.md`, "A rule never judges a pointer-sized row ...").
- `option1-harness.patch` applied as cut. `option1-entries.patch` did not apply to two stores
  (`graphs`, `nc-nojmcexceptionbreakpoint` had gained entries since `4dc8ca7`); its entries were
  merged in by key: 217 new, none changed, none already present.
- **The six rules that matched only truncated rows are deleted**: `graphs`' two `m_handle`
  rules (the hexdbg pairings) and, in each exception-breakpoint store, `_ipForWatsonBuckets`
  against sharpdbg and against hexdbg. The netcoredbg-against-netcoredbg rule in those two
  stores stays (both sides cut, one width class: the harness cannot see it) and its note now
  says so.
- **Measured here (runtime 10.0.13):** `test_diffing` 227 controls, all pass. Whole suite live
  **45 of 46**: `nc-nojmcasyncstepping`, 4 rows, netcoredbg vs sharpdbg only -- sharpdbg's first
  step got no stop within 30 s (a commit and push ran beside it; the recorded load class);
  re-run alone, green; nothing recorded. The dump re-diffs **46 of 46**. 52 rows are judged
  `gap` under the truncation note: 37 by width class (30 `_methodPtr`, 7 `m_handle`) and
  `shapes`' 15 constant rows by their digits.
- **37, not the 39 of 2026-11-13:** `graphs`' two `m_handle` entries under netcoredbg vs hexdbg
  (onRequest) match nothing on Linux now -- `TargetSite` has been an offer in that mode since
  the pointer walls, so its members are not listed. Stale here; whether Windows still lists
  them needs the Windows box. Not pruned (one platform).
- **Not measured: Windows.** `captures-win-x64` is not on a cloud box, so "70 untriaged -> 5"
  is the 2026-11-13 figure (on `4dc8ca7`), and the four deleted Watson rules rest on that
  day's `stale` run. **On the Windows box:** pull, re-diff the archive (`--from-dump
  captures-win-x64`) and expect 5 rows, all `nc-nojmcasyncstepping`; anything else under
  `_ipForWatsonBuckets` is a row a deleted rule used to take.
- **The Mac and linux-arm64** will show their own re-opened rows if they list a pointer at a
  path these two platforms do not: `--accept NOTE --accept-left "<pointer-sized*" --verdict gap`
  per pairing records exactly that class.
- Not run: `cargo test` and vscode-smoke (nothing under `hexdbg/` changed; the binary is
  `4777529`'s code, so the 2026-11-13 `captures-linux-x64.zip` is still this engine's).
  Not filed: `difftest/upstream-drafts-2026-11-13.md` (f).

**Merged to `main` the same day** (fast-forward, the user's request). **Then a fresh comparison**
(`hexdbg/COMPARISON.md`, "Re-measured 2026-12-10"): corpus efficiency unchanged, hexdbg ahead on
every row; agreement tallied per pairing. Three things it found:
- **Two call rows are slower than on 2026-11-02, by the pointer walls:** `Environment.MachineName`
  5.4 -> 8.4 ms and `_appHost.FriendlyName` 4.3 -> 8.0 on `bench_web` -- `localloc` is interpreted
  now, so the evaluation makes `SetErrNo` and then `GetHostName` whole, two calls where there was
  one. Outermost escalation (parked, the user's call) is the kind of change that removes it.
- **sharpdbg upstream is 142 commits past the pin** (`c726bb2`, 2026-12-07; `modules`,
  `breakpointLocations`, many fixes). Every sharpdbg judgement is the September build's. A re-pin
  is a re-triage of its pairing: the user's call when.
- sharpdbg got no stop within 60 s on one async step of `bench_web.py --steps` (once in three
  runs; the tool has no handling for it and died).

(The "next" list that stood here is replaced by the one at the top of this section; the two
user calls it named that are now decided are the re-pin and outermost escalation.)

## Cloud session, 2026-11-13 (linux-x64) -- start here

Branch `claude/download-file-container-43hxko`, off `main` at `52801da`. The Windows section
below is the state this continues; its item 1 (the 101 rows) is done as far as a cloud box can.

**Triage of the Windows rows, from `captures-win-x64` (`--from-dump`; nothing launched):
31 recorded in seven classes, 70 left open on purpose. The archive re-diffs 43 of 46.**

| Rows | Scenarios | Verdict | Cause, as recorded |
|---:|---|---|---|
| 8 | `linq` | `gap` on netcoredbg | The Windows twin of the Linux/Mac entries: `DateTime` in the box's culture (`14/2/2026 12:00:00 AM`); sharpdbg and always show the same text. |
| 1 | `members` | `gap` | sharpdbg's `DllNotFoundException.ToString()` in Windows' wording; the twin of the Linux/Mac entries. |
| 1 | `usings` (always) | `gap` on netcoredbg | `touched` as `{31/12/9999 11:59:59 PM}`, sharpdbg's text. |
| 1 | `usings` (onRequest) | `expected` | The offer class. On Windows `CultureInfo` is already initialised, so the wall is one further on: `TextInfo.ToLowerAsciiInvariant(string)` allocates with `string.FastAllocateString` (`TextInfo.cs:377`, v10.0.1). Read from source, not traced. |
| 6 | `graphs` | `expected` | The offer class, a later wall than Linux's. **Not "an FCall on 10.0.1"** (the first reading below): `TypeHandle.GetCorElementType` is the same QCall in v10.0.1 and v10.0.13. Linux offers these six rows too, at an uninitialised static (`LocalAppContextSwitches`, `nint`); on Windows those are initialised and the interpretation reaches the QCall and `RuntimeType.get_Cache`. Process state, not runtime code. |
| 3 | `comparer`, `nc-evalarraysindexers` | `expected` | `EqualityComparer<int>.Default` is already initialised at the first stop on 10.0.1, so the missing-key lookup runs on to `System.SR`: the text and cause already recorded one stop later. |
| 8 | `nc-exceptionbreakpoint`, `nc-nojmcexceptionbreakpoint` | `expected` | The always arm's twin of the onRequest entries: `_watsonBuckets` (5616 bytes) counted in `indexedVariables` where netcoredbg uses `namedVariables`. |
| 3 | `nodeviews` | `expected`, a rule | `_ipForWatsonBuckets` under `SyncRoot`'s `NotSupportedException`, netcoredbg/net10.0 vs net9.0 only -- one debugger against itself, so "both read it alike" is true there. |

**Left open, and why:**
- **65 rows, `_ipForWatsonBuckets` netcoredbg vs hexdbg-always** (37 + 28). This is the pointer
  decision (item 2 below), not a triage class: in all 65 netcoredbg's value is below 2^32 and
  the always arm's is `0x7ffd........`. Adding the rule the other pairings have would bless a
  truncation as "an address that moved". They stay untriaged until the rules are decided.
- **5 rows, `nc-nojmcasyncstepping`, netcoredbg vs sharpdbg**: sharpdbg's second step (a
  step-in) got no stop within 30 s, then `continue` timed out. That is the README's recorded
  load class (sharpdbg decompiles CoreLib on its first no-JMC step; "not recorded", README
  "Keep the box quiet"). **On the Windows box: re-run that scenario alone**; record nothing
  unless it repeats on a quiet box.

**The two `cargo test` failures on Windows have the same root as two of the classes above**
(statics that 10.0.1 has already initialised at the stop): `preloaded::a_null_from_...` is the
`comparer` class, `funceval_dispatch::a_value_type_named_by_a_typedef...` the `graphs` one.
Both tests assume Linux's process state; still the user's decision how to make them hold.

**The pointer finding, nailed down (an agent; `wip/pointer-rules-2026-11-13/README.md` has every
number, `difftest/upstream-drafts-2026-11-13.md` the four drafts, none filed):**
- **Cause:** netcoredbg `src/debugger/valueprint.cpp` `PrintValue`, lines 842-848:
  `ELEMENT_TYPE_I` is read as `*(int*)`, `ELEMENT_TYPE_U` as `*(unsigned int*)`. Pin `9744e1f`;
  upstream master's file is byte-identical. Scope: `nint`, `nuint`, `IntPtr`, `UIntPtr` only
  (`nint` sign-extended from bit 31, `nuint` zero-extended); `long`/`ulong` are right. **Not
  raw pointers** (the Windows note's "every pointer-sized value" is too wide): an invalid `int*`
  or any `delegate*` fails netcoredbg's whole `variables` request, a `void*` makes it exit.
- **Pinned in the corpus:** `shapes` has `wideNint`, `wideNuint`, `highBit` and `wideLong`
  (`4dc8ca7`); netcoredbg shows `1450744508` for `0x123456789ABC`. 39 rows judged in three
  classes. **The Windows and Mac archives predate these locals: do not prune `shapes` from them.**
- **Counted:** 15 rules, all `expected`, bless **152 truncated rows on Windows and 39 on Linux**.
  Rows where both arms show a whole address that merely moved -- the case the rules were written
  for -- **0 on both platforms**.
- **Both ways out are built, neither applied** (the user's call; each is `git apply`):
  option 1, the harness marks a native-int row whose two sides differ in width class, no rule
  may judge it, and its fingerprint is the width classes (11 new controls; 217 entries, keys
  the same on both platforms; six rules go dead and should then be deleted); option 2, the rules
  re-graded to `gap`, still value-blind. Either also judges the 65 open Windows rows (101 -> 36
  with the 31 above not counted; on this tree 70 -> 5). The agent recommends option 1.
- **Found on the way:** netcoredbg names a `long`-backed enum from its low 32 bits; sharpdbg
  lists a `nint` local but cannot evaluate it. **hexdbg, to look at:** a `delegate*<int,int>`
  local renders as `{nint}` with no address (`int*` and `void*` render as `0x...`).

**The `params` expanded form, built (an agent; `346c63b`, EVALUATOR.md's entry, and
`wip/params-expanded-2026-11-13/README.md` for what is parked).** Binding as C#'s §12.6.4.2:
normal form first, expanded only where normal does not apply; betterness incl. C# 13's span over
array. The gathered array lives on the interpreter's heap, as `new[] {..}` already does: nothing
is allocated in the program and no call is made for it. `compiler_sweep.py --set params` (new,
318 expressions over `corpus/Extensions/Params.cs`): 302 agree with the compiler, 16 refused, no
wrong answer; all six sets 12,043 expressions, no wrong answer, 92 refusals (51 before, on 11,683).
- **The headline rows still do not answer on .NET 9/10.** `Split(',')`, `string.Join(",", a, b)`
  and `string.Format` with four values now bind, as the compiler does, to the
  `params ReadOnlySpan<T>` overloads, are interpreted, and stop at interpreter walls: `localloc`
  (14 rows), the address of a field of a string the evaluation built (10), a JIT placeholder (4),
  the address of a copy (3). A span cannot be handed to a func-eval, so escalation cannot carry
  them either. The program's own `params` methods answer.
- **Fixed on the way, none specific to `params`** (`9ab4278`): an interpreted `x is string` /
  `is int[]` / `is object` on a live value answered false; a built string reached no `object`
  parameter (false CS1503); inference took only the first bound (false CS0411).
- **Parked, the user's:** (A) may a gathered array be made in the program for a call that must
  be made there (`basket.Locked(1, 2, 3)`; same kind of act as the string and the box)? (B) what
  a `params ReadOnlySpan<T>` call that must be made in the program does: stay refused, call the
  array twin (not the method the program's compiler bound), or take the interpreter walls down
  (no decision needed; `localloc` first).
- **Not fixed:** `Gather.Kind(pobjects)` refused ("comparing a 32-bit integer with an object
  reference"): a boxed int element of the program's `object[]` reaches the stack as the number.

**State on the merged tree (`855075a`'s code; linux-x64, runtime 10.0.13, a quiet box):**
`cargo test --release` **633 of 633** (1 ignored, the sweep's own); whole suite live **46 of 46**,
nothing to triage; `test_diffing` all controls pass; the Windows archive re-diffs 43 of 46 (the
70 rows above). vscode-smoke not re-run on the merge (nothing under `crates/hexdbg` changed);
`sourcemap,attach` 16/16 before it. **`captures-linux-x64.zip` re-packed on this code** (46
scenarios, with `shapes`' native-int locals; gitignored -- sent to the user from the session).

**A function pointer is shown as its address** (`delegate*<int, int> entry` in `corpus/Memory`
read `{nint}`, typed `nint`; now `0x...`, typed `delegate*<int, int>`), and the signature reader
reads past the method signature after `ELEMENT_TYPE_FNPTR`, which it did not. `tests/memory.rs`
fails with the change off. On it: `cargo test --release` 633 of 633; whole suite 45 of 46 with an
agent building beside it -- `stepping`, six rows, netcoredbg vs sharpdbg only (12 frames against
4 at stops 4 and 5: the await-continuation race, the inline shape against the dispatched one);
re-run alone, green; nothing recorded. No row anywhere moved for the change itself.

**Three interpreter walls down (an agent; merged as `4777529`; EVALUATOR.md "three pointer
walls", `wip/params-expanded-2026-11-13/README.md` for decision B's numbers).** `localloc` as
bytes, a pointer along a string's characters, the address of an element of an array the
evaluation built. `"a,b".Split(',')[1]` answers `"b"` and `"xyabyx".Trim('x', 'y')` `"ab"` --
under `always` only: `Span<T>(void*, int)` runs `IsReferenceOrContainsReferences<T>()` in the
program, so `never` refuses there. Of the 31 expanded-call rows, 15 answer and 16 are refused,
every one at a JIT placeholder (`Unsafe.As<TFrom,TTo>` 11, `Type.get_TypeHandle` 3,
`Unsafe.AsRef` 2): **`string.Join(",", a, b)` and `string.Format` with four values still do not
answer**, and decision B is still the user's.
- **Two wrong answers found on the way and fixed, neither the walls' own.** A boxed `0` or
  `false` the program holds was null to `brtrue` (`Gather.FirstText(pzeros)` answered `"null"`,
  the program `"0"`; the same root as the `Kind(pobjects)` refusal above, which now answers).
  An override under a closed generic base was matched by signature bytes, so the base's body ran
  (`Shelves.Put(3)` -1 for 103; `corpus/Extensions/Overrides.cs`).
- **For the user to confirm:** `Unsafe.Add` and `IsAddressLessThan`, admitted 2026-10-31 for
  element pointers, now also answer for a `localloc` pointer and a string-character pointer.
  The 2026-10-31 text lists "a string's characters" as staying refused; `youngest.Name[1]`
  answers `'o'` under `never` now, and `funceval_spans.rs` and `linq.rs`, which recorded that
  refusal, were changed. No new placeholder is answered.
- **The cost, under `onRequest`:** interpretation goes deeper before it stops, so 21 rows whose
  offer named e.g. `Shapes.Person.ToString` now name a runtime call (`Lzcnt.get_IsSupported`,
  `IsReferenceOrContainsReferences`, `ArrayPool<char>`'s initializer) -- judged `expected`, but
  the fingerprints name `Lzcnt`, so **arm64 will re-open them**. `graphs`' `TargetSite` went from
  a shown value to an offer (4 `expected`). 1 `gap` in `linq`, 4 `gap` for `StackTrace` under
  `always` in the two exception-breakpoint scenarios (why `always` leaves an offer there is not
  traced). Two sweep rows that answered are now refused at the replay limit:
  `double.Parse("-7.5", InvariantCulture)` and `Convert.ToString(vm)`.
- `compiler_sweep.py`, seven sets (new `stack`, 46 over `corpus/Extensions/Stackalloc.cs`):
  12,137 expressions, no wrong answer, 85 refusals (the agent's run, before the merge).

**State on the merge (`4777529`; linux-x64, 10.0.13, a quiet box):** `cargo test --release`
**646 of 646** (1 ignored); whole suite live **46 of 46**, nothing to triage; `test_diffing` all controls pass.
**`captures-linux-x64.zip` re-packed on this code** (46 scenarios; gitignored -- sent to the user).
vscode-smoke not re-run (nothing under `crates/hexdbg` changed).

**vscode-smoke's five Windows failures, addressed from here, not run on Windows** (`suite.js`):
`sourcemap`'s two checks compared the frame's path to `os.tmpdir()`'s spelling with `===`;
VS Code spells the drive letter in lower case, so they now compare as Windows does (the read:
the adapter was right, the test was not -- confirm on the box). `attach`'s cleanup retries
`rmSync` for two seconds (a file still held after that is a real finding). `terminal` and
`children` are not run on win32 and say so (both features are Unix-only in the adapter).
Linux: `sourcemap,attach` 16/16 under `xvfb-run -a npm test` (a cloud box has no display).

## Windows session, 2026-11-13 (win-x64) -- start here

`main` pulled to `8f48a9d` (344 commits; every `ccr-*`, `claude/*` and `mac-2026-10-25` branch
was already in it). The Windows box had not run anything since 2026-10-04 (41 scenarios; there
are 46 now). Runtime here is 10.0.1 (the cloud's is 10.0.13, the Mac's 10.0.11). The box was
not freshly booted (39 hibernate resumes, `tools/bench_ready.py`): no timings taken.

**Built:**
- **`ppdb::pe::PeFile::codeview` prefers the portable entry.** A ReadyToRun image built on
  Windows carries two CodeView entries -- `System.Private.CoreLib.ni.pdb` (a Windows PDB) first,
  the portable PDB second -- and `codeview` returned the first. So on Windows CoreLib's symbols
  were never looked for on a symbol server (`find_symbols` saw "not portable") and a correct
  PDB beside it would be refused as a mismatch (`find_for_assembly`). Found by
  `symbol_server.rs` on win-x64. New `ppdb/tests/runtime_images.rs` reads this box's CoreLib;
  fails with the change off (`ni.pdb`), passes with it.
- **Tests that assumed Linux, fixed** (the engine was right in each): `procs` (attach by name is
  Linux/macOS only; on Windows the test checks the refusal), `throws` ("Unable to load DLL" is
  Windows' wording), `mcp` (a path joined as `"a/b"` kept its slash), `funceval_threads` (a
  1 ms `Thread.Sleep` is ~15.6 ms on Windows: 21 ticks in 300 ms; threshold 50 -> 10, the
  frozen case is still exactly 0), and `nodebug.rs`' test module (all `#[cfg(unix)]`, so an
  unused import warned on Windows).

**State on Windows:** `cargo test --release` 606 run: all pass but two, below. `test_diffing`
all controls pass. vscode-smoke **220/225**, below. Whole suite **36 of 46 green, 101 rows in
ten scenarios untriaged** (captures dumped to `captures-win-x64`; the 2026-10-04 generation
kept as `captures-win-x64-2026-10-04-dir`/`.zip`). Not triaged yet; the classes:

| Rows | Scenarios | Class (first reading, not yet a verdict) |
|---:|---|---|
| 73 | `nc-exceptionbreakpoint`, `nc-nojmcexceptionbreakpoint` | `_ipForWatsonBuckets` (and `_watsonBuckets` paging) against **hexdbg-always**: the onRequest pairing has the per-process rule, the always arm (added after Windows last ran) does not. Watson is Windows-only, which is why Linux was green. |
| 6 | `graphs` | onRequest offers a call for `InvocationFlags`/`Invoker` (`TypeHandle.GetCorElementType`) and `ReflectedTypeInternal` (`RuntimeType.get_Cache`) where 10.0.13 interprets: an FCall on 10.0.1. |
| 3 | `comparer`, `nc-evalarraysindexers` | onRequest offers `System.SR`'s type initializer at the first stop (`dict[7]` throwing): not yet run on 10.0.1 there; the second stop is the recorded class. |
| 2 | `usings` | `touched` (`DateTime.MaxValue`): onRequest offers `TextInfo.ToLowerAsciiInvariant`; always answers `{31/12/9999 11:59:59 PM}` in this machine's culture. |
| 8 | `linq` | `DateTime` results in this machine's culture (`14/2/2026`), netcoredbg absent: the recorded rows re-opened by the value. |
| 1 | `members` | sharpdbg's `DllNotFoundException` text in Windows' wording. |
| 3 | `nodeviews` | netcoredbg net10 vs net9 on `SyncRoot`'s `_ipForWatsonBuckets` (Windows-only field, no rule on that path). |
| 5 | `nc-nojmcasyncstepping` | netcoredbg vs sharpdbg, not yet read. |

**Found, for the user -- a rule that blinds the harness:** **netcoredbg shows every
pointer-sized value cut to its low 32 bits, on every platform.** At the same stop on Windows,
hexdbg `0x7ffd5d2d543e`, netcoredbg `0x5d2d543e` (`_ipForWatsonBuckets`); likewise `m_handle`
and delegates' `_methodPtr` (79 values on win-x64; the Mac's `0x1095a3408` is netcoredbg's
`0x0bcb3408`, linux-arm64 the same). hexdbg-always and sharpdbg agree to the bit. Every such row
is blessed `expected` by per-process "a code address differs between runs" rules (e.g.
`ported/adjudications/nc-exceptionbreakpoint.json`: "both arms read the same field the same
way" -- false). A rule cannot tell a moved address from a truncated one. Options: a
fingerprint on the magnitude (both > 2^32 or neither), or the rules narrowed and the rows
judged `gap` on netcoredbg; and an upstream draft (not filed).

**Two `cargo test` failures, left for a decision:**
- `preloaded::a_null_from_an_uninitialised_static_is_an_offer_not_a_throw`: on 10.0.1
  `EqualityComparer<int>.Default` is already initialised at the stop, so `small[1]` answers
  `"one"` (correct) and the test's premise does not hold. Same family as the `System.SR` rows.
- `funceval_dispatch::a_value_type_named_by_a_typedef_is_a_value_type`:
  `error.TargetSite.InvocationFlags` under `always` is refused: after `LazyCreateSignature` is
  made in the program the replay takes another path (its call 2 is now
  `TypeHandle.GetCorElementType`), and the run is refused rather than answered with another
  call's result. A refusal, not a wrong answer; the replay limit the outermost-escalation patches
  are about (not tried with either).

**vscode-smoke's five:** `terminal` and `children` time out (both features are Linux-only and
the sessions are not gated on Windows); `attach` passes its checks but its cleanup's `rmSync` of
`hexdbg-byname-*` fails EPERM (a file still held open); `sourcemap` (2) reports the frame in the
mapped copy with a lowercase `c:` and fails -- not read yet.

**Next, in order (the user: continue on a cloud session):**
1. Triage the 101 rows per class. **A cloud box cannot produce these rows; it needs
   `captures-win-x64.zip`** (packed 2026-11-13 on this commit's engine, 0.5 MB, gitignored --
   the user carries it). Unzip it to `difftest/captures-win-x64` and re-diff from the dump
   (`python -m difftest.run --from-dump ...`, see `difftest/README.md`) to triage; a row whose
   cause needs Windows to confirm is left for the Windows box, not guessed.
2. Decide the pointer rules (above) with the user.
3. Gate or port smoke's `terminal`/`children`/`attach` on Windows and read `sourcemap`
   (needs the Windows box).
4. Then the 2026-11-02 list below.

## Cloud session, 2026-11-02 (linux-x64) -- start here

Branch `claude/gracious-lovelace-ntmrtu`, off `main` at `09ba4c3`, pushed; **not merged to
`main`** (the user's call; the user usually commits straight to `main`). Items 1-3 of the Mac's
handoff block below, done; this box runs .NET 10.0.13 (`refs/runtime-v10.0.13`).

**Built:**
- **Item 1, extension methods only from the namespaces in scope** (`428125e`; EVALUATOR.md's
  Jellyfin entry). C#'s search, set by set, innermost first, as Roslyn's expression evaluator
  builds it (`CompilationContext.CreateBinderChain`: the n-th PDB import scope belongs to the
  n-th namespace level). `using static` brings a type's extensions in; an alias brings none;
  no PDB or a `[DebuggerDisplay]` scope: the namespaces alone. **Measured on the built IL:**
  `corpus/Extensions`' `numbers.Any()` in `Main` compiles to the program's own `Untyped.Any`
  (in the frame's namespace, searched first), not LINQ's -- `extension_calls.rs` said the
  opposite; both answer `true`; corrected (`5d42343`). `corpus/ExtensionScopes` (implicit usings
  off) + `tests/extension_scopes.rs`, both failing with the change off. Jellyfin's
  `SystemController.cs` imports `System.Linq` (read 2026-11-02), so its LINQ rows still answer.
- **Item 2, decision (ii-b), built narrower than written** (`7f42e22`, an agent; merged
  `451109e`). **The rule as written gave wrong answers, measured:** making whole the outer frame
  whose arguments are program values answered `countdown.Last()` 1 -- by luck -- and
  `countdown.Max()` 1 (program: 3), `countdown.Sum()` 1 (6): `Countdown.GetEnumerator` returns
  its one ticker from a field, so the whole frame got the ticker the replay's `MoveNext`s had
  already advanced. That is why the Jellyfin entry said "no outer frame is offered". **Built:**
  a stale read lets a frame be made whole only if the object whose read went stale was made by
  a call made in the program *inside* that frame (so made whole it makes a fresh one -- Kestrel's
  `GetEnumeratorFast` shape) and the frame does not take it. `corpus/Extensions` `Rounds` (a
  fresh enumerator per `GetEnumerator`, counted): `rounds.Last()` 1 with exactly one `Last`
  made, `Max()` 3, `Sum()` 6, `Where(x => ..)` still refused; `countdown.Last()/Max()/Sum()`
  refused with today's sentence. Also fixed on the way: `Enumerable.Last<int>` made whole was
  refused as "returns a struct". **Open (the user's):** `countdown.Last()` does not answer 1.
  Answering it would mean not making the `MoveNext`s at all -- e.g. when a writing frame is
  first escalated, make the *outermost* eligible frame instead of the innermost -- which
  changes every writing escalation. Not run on Jellyfin (`Headers.Last().Key`).
- **Item 3, speed on a real application** (`5a66898`; EVALUATOR.md "speed on a real
  application", COMPARISON.md's new table). **Jellyfin could not be built here** (the session's
  permission classifier refused running its build, external code), so
  `difftest/tools/bench_web.py` stands in: a small ASP.NET controller app with Jellyfin's
  `SystemController` shape. It reproduced the gap (`Environment.MachineName` 4 ms at a corpus
  stop, 23 ms here) and callgrind found the cause: **not the calls** (0.2-1 ms each) but the
  evaluator's scans, which grow with the application -- `Modules::find_type` over every module
  (37%), a quadratic `getter::listed_on` reached by describing values nobody reads (37%), the
  `[Extension]` scan over every type (46% of what was left), metadata rows re-read through COM
  (`method_props` 14,652 times). All cached or removed; 11.4 G instructions -> 1.0 G; quiet box,
  ms: `_appHost.HttpPort` 23.4 -> 9.2 (netcoredbg 4.1), `Request.Headers.Any()` 105.9 -> 16.2
  (18.8), `HttpContext.Request.Headers.Count` 42.1 -> 13.0 (9.8), `Environment.MachineName`
  24.9 -> 5.4 (sharpdbg 4.9). Left: the re-walk after each call (the runtime's unwind) and the
  replay's n+1 interpretations. `HEXDBG_TRACE` lines now carry milliseconds.
- **vscode-smoke session 17, `settings`**: `enableWriteMemory: false` through VS Code (the
  10-31 list's "a smoke check for one non-default setting").

**Earlier, on `5a66898`:** `cargo test --release` **620 of 620** (617 before,
+2 `extension_scopes`, +1 `Rounds`; **621 on `18e91be`**, whole suite 46/46 there too); **whole suite 46 of 46, nothing to triage** (on `5a66898`,
dumped to `captures-linux-x64`; the run on item 1 alone had one row in `nc-nojmcasyncstepping`,
sharpdbg's first step timing out at 30 s under load -- the recorded class -- green in this one);
`test_diffing` all controls pass; **vscode-smoke 244/244** (239 + session 17).
**State at the end of the session (`effab89`'s code, evening of 2026-11-02):** `cargo test
--release` **626 of 626** (+1 struct return, +1 `??`/skipped operands, +1 `?:` table, +1 lifted
operators, +1 call-site conversion, +1 computed-string receiver; `compiler_sweep.rs` ignored, run by its tool); whole suite
**46/46** on this code; `compiler_sweep.py` 11,683 expressions in five sets, no wrong answer (51 refusals listed);
whole suite **46 of 46** -- one full run had 17 rows in `asynciter` between
netcoredbg/net10.0 and netcoredbg/net9.0 only (the oracle's net9.0 `continue` timed out at 30 s;
no hexdbg arm in the pairing; not triaged, re-run alone green and re-dumped); `test_diffing`
all controls pass; **vscode-smoke 244/244** and the controls again on this code.
**`captures-linux-x64.zip` re-packed on `effab89`'s code** (46 scenarios; gitignored -- sent to the
user from the session, carry it).

**Found, for the user:**
- `HttpContext.Request.Headers.Count` makes `Popcnt.X64.IsSupported` and `Popcnt.X64.PopCount`
  in the program -- two of its four calls. That is item 4's `Isa.IsSupported` family (the
  user's call): answering `IsSupported` false for the runtime's own code, as `f49151a` does for
  `Vector*.IsHardwareAccelerated`, would interpret the scalar fallback instead.
- sharpdbg's `TypeLoadException` on `HttpContext.Request.Headers.Count` (Mac list item 6)
  reproduces on `bench_web` -- no Jellyfin needed. Narrowed to its shape: a property of a **generic**
  interface, implemented explicitly, read through the interface (`IGen<string> gen; gen.Count`);
  the non-generic case answers. Drafted, not filed: `difftest/upstream-drafts-2026-11-02.md` (e).

**Later the same day:**
- **`Isa.IsSupported` family, built and parked for the user** (`wip/isa-issupported-2026-11-02/`,
  its README has the numbers): answered `false` when the runtime's own code asks, as
  `IsHardwareAccelerated` is. `Headers.Count` 13.0 -> 2.9 ms, `Headers.Any()` 16.7 -> 6.1,
  same answers; `cargo test` 621 with its test (fails with the change off); seven evaluation
  scenarios green. One `git apply` to take it.
- **The async step's cost is the "returned" rows** (`bench_web.py --steps`; COMPARISON.md):
  hexdbg 8.0-9.5 ms a step against netcoredbg 6.7 / sharpdbg 7.6; with `returns.rs`'s
  return-value breakpoints off (a throwaway build) 5.4-6.5. Each call on the stepped line is one
  more stop-and-continue. Whether to offer a switch is the user's.
- **A side effect the debugger leaves in the program, measured (not fixed):** each evaluation of
  `_appHost.HttpPort` on `bench_web` raises the program's configuration provider reference count
  by one (`_appHost._config._providerManager._refCountedProviders._refCount` 1 -> 4 after three;
  netcoredbg 1 -> 1). Round 1 makes `ReferenceCountedProviderManager.GetReference` in the program
  (in place of `Monitor.TryEnter_FastPath`); round 2 meets an interpreter limit further on and
  makes the enclosing `AppHost.get_HttpPort` whole, which takes and releases its own reference --
  the first round's is never released (its interpreted `using` never runs). **The shape:**
  escalation making whole a frame that already contains calls this request made.
- **Outermost escalation, built two ways and parked** (`wip/outermost-escalation-2026-11-02/`,
  README has every number; both patches apply to this branch, one or the other): when escalation
  can make a frame, make the *outermost* eligible one instead of the innermost -- (A) only for a
  writing frame, (B) for every escalation. Neither gave a wrong answer or lost a debuggee.
  - `countdown.Last()/Max()/Sum()`: refused today; **1 / 3 / 6** under A and B (one real
    `Enumerable.Last` etc., as VS and the oracles do; a second `Last()` then throws, as in the
    program). `rounds`: same answers, one enumeration per aggregate instead of two.
  - **The `HttpPort` reference-count leak: only B fixes it** (1 -> 1, one call); A leaves it (the
    walls there are a lock and a string address, not a store).
  - B makes 24% fewer calls over seven scenarios (46% fewer whole frames); `HttpPort` 9.6 -> 4.2
    ms, `Environment.MachineName` 5.6 -> 3.2.
  - Cost: A re-opens nothing in difftest and changes 2 `extension_calls` tests (to the program's
    values); B also re-opens 49 rows (44 `onRequest` offers renamed to the getter the row is for,
    5 `always` rows newly answered, correctly) and one `funceval_escalation` assertion. B gives up
    "interpret as much as possible, make the least call" for every escalation.
  - The agent recommends **B if outermost at all**; A is the conservative choice. The user's call.
- **A struct a call made in the program returns is answered** (`18e91be`, an agent; EVALUATOR.md
  section 8, after the speed entry). The runtime already boxes a func-eval's value-type result
  and holds the box with a strong handle of its own (`funceval.cpp` `UnpackFuncEvalResult`), so
  `kept_answer` keeps it as an object and the replay unboxes it each round -- the box is the copy
  that survives the `Continue`. `struct_return` now refuses only (a) a method with no IL body
  (the 2026-10-20 garbage measurement), (b) a ref struct, (c) a hardware vector, (d) a struct of
  nothing but unmanaged pointers (`TypeHandle`; without (d), 5 `onRequest` rows in `generics`/
  `nodeviews` offered `TypeHandleOf` where they showed `{System.ValueTuple<int, string>}`).
  **`Request.Headers.Last().Key` on `bench_web` answers `"Accept-Encoding"`** (sharpdbg agrees;
  netcoredbg throws), 30 ms median against sharpdbg's 58. `corpus/Extensions` `Ledger`/`Mark`/
  `Tally` + `a_struct_a_call_made_in_the_program_returns_is_answered` (fails with the change
  off). Not re-measured together with either outermost-escalation patch (both still apply).
  **Found on the way, not fixed:** `x ?? 5` with `x` a call returning `int?` is refused as
  CS0019 (`binder.rs` `coalesce_rule`), interpreted or made.
- **`??` over a call's `int?`, and operands C# skips** (EVALUATOR.md, the entry after the
  struct-return one). (1) A call returning `int?` (a `Nullable` copy) was refused by `??` as
  CS0019 and by every other operator as a struct copy; now it is a lifted operand
  (`ledger.Peek(2) ?? 5` 27, `+ 1` `int?` 28). (2) **A correctness bug with side effects in the
  program:** the fold evaluated the operand C# does not -- the right of a short-circuiting
  `&&`/`||`, the `?:` branch not taken, the right of `??` when the left has a value -- and a
  call it needed was *made*: `ledger.Reads > 100 && ledger.Best().Value > 0` ran `Best`
  (`Reads` 0 -> 1); `||`/`?:` shapes were then refused as stale reads. Now read under
  `funceval::not_evaluated` (no call made, recorded or offered) and typed from declarations
  where it would need one. `cargo test` **622 of 622**; whole suite 46/46 on the first build of
  it, and **46/46 on the final tree (`c1cabfd`'s code), `test_diffing` all controls pass**.
- **`?:` typed as C# types it** (EVALUATOR.md, the entry after that). Two primitive branches
  were promoted as a binary operator's operands: `true ? (byte)1 : (short)2` answered `int`
  (C#: `short`), `5 : 6u` `long` (`uint`), `8UL : 1` refused (`ulong`), `(sbyte)1 : (byte)2`
  `int` (CS0173). Now Roslyn's rule, every row compiled with the .NET 10 SDK here; fold and
  binder share `primitive::branch_type`. Under it, `implicit_numeric_conversion` had no
  widenings below `int` (`byte`->`short`, `char`->`ushort`; its own test said so) -- added,
  which also lets overload resolution take a `byte` argument for a `short` parameter, as C# does.
- **A test race, fixed:** `inherited.rs` `launches_at_once_each_get_their_own_streams` failed 1
  run in 25 -- it read the process's stdio while a parallel test of the same binary had a
  launch's swap installed. The binary's tests now run one at a time (0 in 40).
- **The C# compiler as a third oracle** (`difftest/tools/compiler_sweep.py`; EVALUATOR.md entry).
  Compiles ~5,100 primitive expressions with the .NET SDK and diffs value, static type and CS
  error against hexdbg (10,236 expressions in three sets: constants, the rest, and locals --
  `corpus/Extensions` gained one local per primitive type). Found and fixed: `((int?)null) &
  1.5f` answered a `float?` null (CS0019); a lifted ambiguity reported as CS0019 (CS0034);
  `vni << vu` answered null (CS0019); `(bool)vni` threw where C# says CS0030; and (the `calls`
  set, CoreLib overloads under `always`) **a live primitive argument was never converted to its
  parameter** -- `Math.Max(vl, vi)` refused, `Math.Max(vi, vm)` handed a decimal parameter an
  int32. Now 11,452 expressions agree, the deliberate unchecked-constant classes aside. A fifth
  set, `strings`, found no wrong answer but made `"abc".ToUpper()` answer (a computed string is a
  receiver now) and turned a false CS1503/CS1501 into an honest refusal for `params` calls.
  **Next for the evaluator, measured by that set:** the `params` expanded form (`Split(',')`,
  `string.Join`, `string.Format` with several values) -- the commonest refusal left in it. Run it after touching `primitive.rs`/`fold.rs`.
- **Mac item 5 (a field through an interface-typed receiver), more evidence:** on `bench_web`,
  `_appHost._config` (`_appHost` declared `IAppHost`, `_config` a private field of `AppHost`):
  hexdbg answers through the runtime type, **and so does netcoredbg** (`{...ConfigurationManager}`);
  sharpdbg refuses as C# does ("'IAppHost' does not contain a definition for '_config'"). The cast
  `((AppHost)_appHost)._config` answers in hexdbg and sharpdbg (netcoredbg cannot parse a cast).
  So "both oracles refuse" on Jellyfin was about that expression (`_allConcreteTypes.Length`),
  not the rule; the C# answer is still a refusal. Still the user's call.
- **A call's re-walk is the runtime's:** the first frame access after a `Continue` costs ~1.3 ms
  (the top frame alone); a whole walk right after, 0.27 ms. Avoiding it needs replay rounds that
  do not read the frame (EVALUATOR.md's speed entry, "Left") -- not started.

**Next, in order:**
1. The user: outermost escalation (A, B, or neither -- B also fixes the reference-count leak);
   the `Isa.IsSupported` patch (take it or not); a switch for the "returned" rows (or not);
   Mac item 5. Each patch in `wip/` is one `git apply`, then the whole suite and the Mac.
2. Jellyfin on a box that can build it: `bench_project.py` before/after `5a66898` (expect the
   call rows to fall as `bench_web`'s did); `Headers.Last().Key` should now answer (`18e91be`).
3. The Mac: pull, `cargo test` (the `extension_scopes`, `Rounds` and struct-return tests are new), the whole
   suite, re-pack `captures-osx-arm64.zip` on this commit. Windows when it comes.
4. Then the Mac handoff's items 4-6 below (unchanged), and the three-platform prune.

## Handoff to the next cloud session (written on the Mac, 2026-11-01)

`main` at `70d0353` + this note, pushed. The user commits straight to `main`. The Mac section
below has the full state; this block is the to-do list, in order.

1. **Build decision 2a(i), decided by the user 2026-11-01 ("yes, like C#"): extension methods
   only from imported namespaces.** `binder.rs` `extension_candidates` scans every `[Extension]`
   class in every module, now filtered by accessibility only. Add C#'s rule (§12.8.10.3): a
   candidate's namespace must be the frame's namespace or one enclosing it, or imported by a
   `using`/`global using` in force at the frame; a `using static` type's extensions count as
   well. The PDB import scopes are already read for type names (`eval/mod.rs` `type_prefix`,
   "the `using` directives in force at the frame (the PDB's import scopes, innermost first)"),
   so reuse them. **Roslyn's expression evaluator does exactly this**, which means Visual
   Studio and vsdbg do too (read 2026-11-01, MIT source):
   `src/ExpressionEvaluator/CSharp/Source/ExpressionCompiler/CompilationContext.cs` walks the
   frame's namespace chain and, for each, wraps the binder in
   `WithUsingNamespacesAndTypesBinder.Create(imports.Usings, ..)` built from the method's
   `ImportRecordGroups`. With no import records (no PDB info) it binds against the containing
   namespaces only; follow that. Check first: the corpus's `using` lines and `ImplicitUsings`
   (the suite will show any LINQ row a file no longer imports, and those would be `expected`:
   C# refuses them too), and `corpus/Extensions`'s `Untyped` (the betterness test needs it in
   scope). Record it in EVALUATOR.md's Jellyfin entry, where the "Not done" sentence is.
2. **Decision 2a(ii), decided by the user 2026-11-01: (ii-b), build it** -- on a stale read,
   make the frame that took the collection whole in the program. The research behind it,
   kept: the user asked what Visual Studio does. What the public
   record shows is in EVALUATOR.md's Jellyfin entry, "What Visual Studio does" (2026-11-01; vsdbg
   is never decompiled). In short: VS compiles the expression to IL with Roslyn, has an IL
   interpreter (`, nse` restricts it to that), and otherwise **makes calls in the program**,
   marking the result as a side effect so the Watch window does not re-run it by itself. The
   record does not say whether VS's interpreter steps into `Enumerable.Last` or makes it whole,
   nor whether it re-runs anything. **A measurement settles what it answers.** Ask the user to
   run it in Visual Studio 2022 on Windows (as they measured type initializers on 2026-10-04)
   or VS Code's C# extension: `corpus/Extensions` at `// BREAK: main`, Watch
   `countdown.Last()` (one real call answers `1`, and a second evaluation then throws "Sequence
   contains no elements" because the ticker is the program's own), then
   `countdown.Last(), nse`. Then the options, the user to choose:
   - (ii-a) as recorded: a replay answers its remembered reads, holding a strong handle per
     object read and stopping at the first changed key.
   - **(ii-b), chosen:** on a stale read, **make the frame that owns the enumerator whole
     in the program**: `Enumerable.Last(headers)` as one call, which is what a debugger that
     makes calls does. Its arguments are program values, so the escalation path can carry it.
     It answers `Headers.Last().Key` as `"User-Agent"`. A lambda the expression wrote cannot
     be passed into the program, so `Headers.Where(h => ..).Count()` stays refused. Check first
     why the Jellyfin entry says "no outer frame is offered" (an outer frame that takes the
     *advanced enumerator* would run against the advanced state; one that takes the
     *collection* would not).
   - (ii-c) keep refusing.
   The Visual Studio measurement is still worth having (it says whether VS answers `1`), but
   it does not block building (ii-b). Build it after item 1; a stale read that (ii-b) cannot
   carry (the frame takes the advanced enumerator, or a lambda the expression wrote) stays
   refused with today's sentence. Test: `countdown.Last()` answers `1` on a fresh stop (one
   real `Last` in the program), and `Headers.Last().Key` on Jellyfin answers `"User-Agent"`.
3. **Speed on the real app** (Mac list item 3): a call made in the program costs ~3x the
   oracles (116-133 ms vs 35-45), and a step costs ~8 ms vs 4-6. Part of it is the replay
   itself (an expression with n calls runs n+1 times; EVALUATOR.md section 8, "replay, not
   re-entry"). Measure with `difftest/tools/bench_project.py` on Jellyfin before and after.
   A cloud box needs Jellyfin cloned (`a46fa4559d`) and built; the docstring of
   `bench_project.py` has the command lines.
4. Mac list items 4-6, unchanged: the `Isa.IsSupported` family (the user's call), the
   `_allConcreteTypes` interface disagreement (C# refuses; hexdbg answers through the runtime
   type), sharpdbg upstream drafts.
5. **Platform archives**:
   - `captures-osx-arm64.zip` is `a9f4a9f`'s. It was not re-packed on `70d0353`; the Mac
     re-dumps it next time it has a session.
   - `captures-linux-x64.zip` predates `f49151a`. Re-dump linux-x64 on the current `main`; the
     user can also do this through Docker on their Windows laptop (x86-64).
   - A current Windows archive is still needed.
   - crossdiff pair order: osx before linux, win before osx. The three-platform prune needs all
     three archives on one engine.

## Mac session, 2026-11-01 (osx-arm64) -- start here

On `main` (the user's choice: committed straight to main). Item 2 of the cloud list below, done.

**State on `6421f64`, the Mac:** `cargo test --release` **603 of 603** (601 + 2 new; the 9 Linux-gated
tests do not run here); vscode-smoke **239/239** (before the fix, which does not touch the DAP
surface); **whole suite 46 of 46** on the fixed engine; `test_diffing` all controls pass.
`captures-osx-arm64.zip` re-packed from that run (46 scenarios, 2026-11-01); the 10-25 generation
kept as `captures-osx-arm64-2026-10-25.zip`. `captures-linux-x64.zip` from the cloud verified (46,
taken 2026-11-01) but it **predates `f49151a`**: re-dump linux-x64 before any crossdiff or prune
(its `new int[] { 4, 6 }.Sum()` row is still the lazy offer the fix removed).

**Found on the Mac and fixed (`f49151a`, the user: "can't we fix it"):** `OrderBy(..)` then any
aggregate was refused on arm64 at `Unsafe.SkipInit`, answered on x64. `FillIncrementing` takes a
vector branch from `Vector<int>.Count` elements -- 4 on arm64 (measured), 8 on x64 with AVX2 --
and `nums` has five. Now `Vector*.IsHardwareAccelerated` asked by the **runtime's own code** is
answered `false` (the JIT's answer under `DOTNET_EnableHWIntrinsic=0`; measured identical answers
either way), so CoreLib takes its scalar IL; asked by the user it stays the program's `true`.
EVALUATOR.md section 8 has the argument. Side effect, an improvement: `new int[] { 4, 6 }.Sum()`
answers on a watch read under `onRequest` with no call into the program. **Not covered live on
x64** (no corpus list of eight; the built-array spellings stop first at `GetMethodTable`).
Also: `struct_lambda` pins invariant culture (it failed on the Mac's ICU culture).

**Triaged (`6421f64`):** linq 8 (Mac-culture DateTime twins), members 1 (sharpdbg's dyld text),
linq 2 (the newly answered `Sum()`), all `gap`, fingerprinted.

**Jellyfin, the first real-application measurement** (`difftest/tools/bench_project.py`, written by
an agent today; Jellyfin `a46fa4559d`, net10.0, Debug; hexdbg as of `f49151a`; results and every
DAP message were kept in that session's scratchpad, not the repo). hexdbg had **no hang, crash,
timeout or unverified breakpoint**, and stepped to the same lines as both oracles:

| | hexdbg | netcoredbg | sharpdbg |
|---|---:|---:|---:|
| launch to first stop, ms | 694 | 707 | 856 |
| step over + top frame, ms | 8.6-10.6 | 7.2 | 5.2 |
| curl to controller stop, ms | 36 | 226 | 9 |
| `stackTrace` full (85 frames), ms | 0.18 | 0.75 | 2.23 |
| `variables` `this._appHost` (33), ms | 20 | 68 | 970 |
| field/getter chain evaluate, ms | 0.5-0.7 | 34-40 | 33-34 |
| evaluate needing a call in the program, ms | 116-133 | 36-45 | 33-36 |
| adapter RSS peak, MB | 108 | 132 | 394 |

**Done the same day (`a9f4a9f`): item 1 below, fixed** -- a property inherited from a base in
another assembly (`find_on_type`, `GetBase`) and a bare property name in any frame
(`implicit_this`); two wrong answers found on the way and fixed (`Code.ToString()` and, older,
`Seven.ToString()` answered the bare value, the call dropped). `corpus/BaseTypes` and
`inherited_members.rs`; `cargo test` **606 of 606**, whole suite **46 of 46** (one `threads` race
row in the run before, `flaky`). Jellyfin re-measured on `a9f4a9f`, clean in both runs: the
`ControllerBase` rows answer, and the table is now **COMPARISON.md "On a real application:
Jellyfin"** (README points there). `captures-osx-arm64.zip` re-packed on `a9f4a9f`.

**Done the same day, second batch: item 2 below, and a wrong answer under it.**
`Request.Headers.Any()` answers `true` (both oracles do). Three causes in the binder, all C#'s
own rules: inference to a constructed type (`KeyValuePair<K, V>`: **every LINQ call over a
`Dictionary` was CS0411**; the corpus had none), the better conversion target between two
references (`IEnumerable<T>` over `IEnumerable`), and only *accessible* extension methods
(internal `[Extension]` classes in other assemblies -- EF Core's, System.Reflection.Metadata's
`Select` with LINQ's exact signature -- were candidates; `InternalsVisibleTo` honoured).
**Then a wrong answer the fixes made reachable:** `Request.Headers.Last().Key` answered `null`
(program: `"User-Agent"`). Kestrel's `MoveNext` is made in the program once a replay round, and
each replay re-read `Current` between the memoized calls from the enumerator's final state; the
ordinal check does not see it because the calls still come in the same order. A replay now
**checks its reads** (`funceval::checked_read`): keyed, fingerprinted, a changed value refused
by name, a cache filled from its default let through, statics for alignment only. Two designs
measured wrong first (EVALUATOR.md section 8, the entry "found on Jellyfin the same day"):
guarding the object a writing frame stored into refused every caching getter, and **answering
the remembered values killed the debuggee** (a drifted round passed another read's pointer to a
made call). `corpus/Extensions` + `extension_calls.rs`; `funceval_calls`'s mismatch row is now
refused earlier, at the read. `cargo test` **608 of 608**; whole suite **46 of 46** after one
triage (graphs, `always` arm: the `TargetSite` listing's call budget now reaches two rows further
-- `Module`, `ReturnType` answer as netcoredbg does -- so the offer on `ReturnTypeCustomAttributes`
names the next call; one `gap` entry under its class note); `test_diffing` all pass.
`captures-osx-arm64.zip` was **not** re-packed on this commit (it is `a9f4a9f`'s). Still refused where sharpdbg answers:
any walk past the first header that reads each one (`Headers.Where(..).Count()`).

**Next, in order:**
1. ~~**Inherited ASP.NET members are refused**~~ (fixed, above). The finding as it was: `Request`, `HttpContext`, `ModelState`, `User`, ... -- every property of
   `ControllerBase` -- in every mode and context: `The name 'Request' does not exist in the
   current context`; `this.Request` says `does not contain a field named 'Request' (properties and
   methods are not evaluated in Phase 1)`, an old path's sentence. Both oracles answer. Members
   inherited across Jellyfin's own assemblies work, and the same members reached through a field
   (`_controllerContext.HttpContext.Request.Path.Value`) work: the walk up to a base type in the
   shared ASP.NET framework is the suspect. Every controller in every ASP.NET app hits this.
2. ~~`Request.Headers.Any()`~~ (fixed, above; two decisions it leaves are item 2a). The finding as it was: `Request.Headers.Any()` refused as ambiguous between three **internal** EF Core
   `EnumerableExtensions.Any` copies from namespaces the file does not import (C# considers only
   imported, accessible extensions; both oracles answer `true`). `Headers.Where(h => ...)` on an
   `IHeaderDictionary` fails inference (sharpdbg: 1).
2a. **Two decisions for the user** -- (i) **decided 2026-11-01: yes, like C#**, to build; (ii)
   **decided 2026-11-01: (ii-b)**, make the frame that took the collection whole (both in
   the handoff block at the top). As first written, in EVALUATOR.md's entry: (i) extension
   methods only from **imported namespaces** (C#'s rule; the PDB's import scopes are already
   read) -- a file without `using System.Linq` would then lose LINQ in the debugger, as in C#;
   (ii) let a replay **answer** its remembered reads, holding each object read as a strong
   handle, so a walk over a program-held enumerator that writes (Kestrel's headers) answers
   instead of refusing -- a handle per read is the cost, and the value replay must stop at the
   first changed key (the unguarded version killed the debuggee).
3. Speed on the real app: a call made in the program costs hexdbg ~3x the oracles (116-133 ms vs
   35-45); a step ~8 ms vs 4-6. The corpus did not show either.
4. The `Isa.IsSupported` family (`AdvSimd.Arm64.IsSupported` is what `Headers.Count`'s watch read
   offers to call -- not something the user asked for). `f49151a` left it out on a worry about
   `PlatformNotSupportedException` branches; but `EnableHWIntrinsic=0` turns those off too and the
   framework must still work, so the same argument may cover them. The user's call, then measure.
5. Disagreement not judged: `_appHost._allConcreteTypes.Length` with `_appHost` declared as an
   interface -- hexdbg answers through the runtime type (1030), both oracles refuse (C# would).
6. Oracle defects seen (sharpdbg: `TypeLoadException` on `HttpContext.Request.Headers.Count`; a
   debuggee death after `ReadVirtual` 0x80131C49 in one of four sessions) -- upstream drafts.
7. Then the cloud list below from item 3 (the three-platform prune needs linux-x64 re-dumped on
   this commit and a current Windows archive).

## Cloud session, 2026-10-31 (linux-x64) -- start here

Branch `ccr-6fc780fe-o4thdq`, off `main` at `c3edb16` (PR #4 merged). Coordinator plus agents in
worktrees, at most three at a time (the 2026-10-25 OOM).

**Decided by the user 2026-10-31** (the questions of 2026-10-26 below):
- **(d) yes**: `ceq` of a lambda the expression wrote against a program delegate answers `false`
  (it can never be the same object), which unlocks aggregates after `OrderBy(..)`.
- **(e) hide** an iterator's compiler-generated `<`-named fields, as netcoredbg does.
- **(a) no** console line for a failed condition (the breakpoint's message stays the only place).
- **(b) yes**: a throw's `type` reads as VS's, `int {System.Exception}`, where the declared type is
  known.
- **(c)** not chosen: `wip/throws-2026-10-25/` stays for now.
- **(f) yes**: `namedVariables` on a throw's reference.
- **(g) build the object**: a getter the interpreter runs alone that throws gets a real exception
  object in the program, where the eval policy allows a call into it (not under `never`).
- **(h) yes, a standing rule**: interpreting a framework struct's own methods on a computed
  primitive is admitted under "never made in the program".
- **`wip/spans-2026-10-24/`: take it** (`GetArrayDataReference`, `Unsafe.Add`). The patch no
  longer applies cleanly to `c3edb16` (conflicts in `cil/src/memory.rs`, `cil/tests/interpret.rs`,
  `engine/src/eval/memory.rs`), so it is ported, not `git am`ed.
- **Decimal `CompareTo` under `never` (`Type.get_TypeHandle`) stays refused**: placeholders are
  admitted one at a time with an argument, and none was made for this one.

**Decided by the user 2026-10-31, second round** (questions the first wave raised):
- **Admit `Unsafe.IsAddressLessThan`**, only for two element pointers into the same array,
  answered as an index comparison (the next wall after (d) for every sorting operator).
- **A lambda the expression wrote compared with null answers `false`**; two such lambdas compared
  with each other stay refused (a capturing lambda evaluated twice is two delegates).
- **Throws from the engine's own reads** (member through a null, index past the end, failed cast)
  **stay a recorded gap**: no exception object is made for them (unlike (g)).
- **Upstream reports: drafted, not filed** -- the user files them.

**Built and merged so far today** (each agent's tests fail with its change off; every re-opened
difftest row triaged per class, fingerprinted):
- **run11** on `c3edb16`: whole suite **46 of 46** (`nc-nojmcasyncstepping` re-run alone: sharpdbg's
  first-step 30 s timeout under load, the README's recorded class). **Stale prune, 46 entries**
  (linq 44, nodeviews 2), only those the corpus rules out on *every* platform (breakpoint lines
  and local indexes that no longer exist); **4,955 entries stale on linux-x64 only are left** for a
  prune with the osx and win archives beside it (`python -m difftest.stale`). The linux-x64 archive
  is `difftest/captures-linux-x64.zip` (gitignored; carry it).
- **vscode-smoke `pretest` builds the `Terminal` corpus** (a fresh checkout failed `terminal` and
  `nodebug`: 223/227).
- **Process hygiene** (`2728592`). **The "two ICorDebug sessions in one process collide" cause is
  found**: dbgshim's PAL calls mscordbi's `DllMain(DLL_PROCESS_ATTACH)` on every `LoadLibrary`, each
  replacing the process-wide `g_pDbgTransportTarget`; an attach reads it three times (the third at
  the first event), so a session starting in between connects a second transport to the same
  debuggee, which drops it, and the attach waits out **`0x80131C08` = `CORDBG_E_TIMEOUT`**. Fixed by
  a process-wide start gate (`launch.rs` `StartGate`); 4 launches at once failed 3 of 4 before.
  Also: concurrent launches swapped each other's stdio (output to the wrong session; fixed, a
  mutex); a debuggee no longer inherits earlier sessions' `clr-debug-pipe-*` FIFOs (marked
  close-on-exec before create; **not** the collision's cause; mscordbi still leaks 2 fds per session
  on Unix, a runtime bug); dropping an `Engine` ends its session (no orphaned debuggees); difftest's
  corpus builds take the same flock as the tests; `rerun-if-changed` in both build scripts.
- **The `T?` family** (`a0ef389`): a lambda returning `T?`, `Nullable<T>`'s own members on a lambda
  parameter, a cast to `T?` then a member, boxing a computed `T?` (null or the `T`), a null answer
  typed by its declaration. Wrong answers fixed: `noneInt.Value` was 0; `object.Equals(noneInt,
  null)` was false; `&&`/`?:` took a throwing side they never evaluate.
- **The throw shape** (`a483337`): (b) `declared {thrown}`, (f) `namedVariables`, (g) an exception
  made in the program for an interpreter-alone throw where a call is allowed (fields copied from
  the interpreted constructor; no stack trace, rebuilt each read).
- **`wip/spans` ported, (d) built, (h) recorded** (`fdb0c98`). `wip/spans-2026-10-24/` is deleted.
  (d) alone unlocks nothing: sorting then stops at `Unsafe.IsAddressLessThan` (round two above).
- **(e) the compiler's own `<`-named fields hidden** (`d9520a2`), netcoredbg's test word for word;
  what it loses from outside a method (an iterator's state, hoisted locals) is in difftest/README.md.
- `cargo test --release` on the integrated tree before (e): **572 of 572**.

**Wave 3 (merged, pushed):**
- **`OrderBy(..)` then any aggregate** (`5a70650`): `Unsafe.IsAddressLessThan` admitted (two element
  pointers into one array, by index); **`ldftn`/`ldvirtftn` and delegate construction inside the
  interpreter** (a delegate in the interpreter's heap, invoked by interpreting its method, refused by
  name if it would reach a call made in the program), so `OrderBy(..).Max()/Sum()/Average()/
  ElementAt()`, `Where(..).Where(..)` and `Select(..).Select(..)` answer the runtime's values; a
  lambda against null is `false`. Still refused: `Where(..).ToList()` at `Unsafe.As`.
- **The throw-type walk** (`5b03b50`, `binder::expression_static_type`): C#'s static type through
  lifted operators, `?.` groups (lifted to `T?`), `??`, keyword statics and calls typed by the
  binder's own overload resolution and inference. **Wrong answers fixed:** `int.MinValue / -1` and
  `% -1` threw `ArithmeticException` (the runtime: `OverflowException`, x64 measured, arm64 from the
  JIT source), and over constants the fold wrapped silently; `p.Home != null` in a lambda over a
  live parameter is answered (reference equality or the type's own `operator ==`).
- **Robustness round two** (`ccf2cce`): **the children watcher loads no mscordbi** (registers through
  `RegisterForRuntimeStartup3` with a library provider that refuses it), so a child's announcement
  can no longer break a session starting beside it (forced test: 6 of 6 failed before); **a failed
  start undoes what it made** (`launch.rs` `Undo`, `tests/launch_failures.rs`, a doc-hidden one-shot
  hook `engine::fail_next_start`); the `stepping` race's linux-x64 shapes recorded `flaky` (66
  fingerprinted entries, 16 runs, three shapes incl. a synchronous branch); **eleven test files no
  longer serialise** their sessions (each 20 of 20 under load; full `cargo test` 195 s -> 142 s;
  ~20 other files keep the same lock, not measured; macOS not re-measured, where `gates.rs` crashed
  2026-09-25). **Upstream drafts, not filed:** `difftest/upstream-drafts-2026-10-31.md` -- the
  runtime's `twowaypipe.cpp` (no `O_CLOEXEC`, `Disconnect` never closes); **the PAL `DllMain` bug is
  fixed on dotnet/diagnostics main (#6059) but in no released dbgshim** (9.0.661903, 10.0.750501), so
  that draft asks for a servicing release; two sharpdbg defects. dbgshim 10.x packages now exist on
  NuGet (the `shim.rs` comment saying otherwise is stale; untried).

**Wave 4 (merged, pushed):**
- **Nine preference settings** (`430af1f`, the user's request of 2026-11-01), each defaulting to the
  recorded decision, in launch/attach and the per-user settings file (launch wins key by key):
  `showCompilerGeneratedMembers` (false), `throwTypeFormat` (`declaredAndThrown` | `thrown`),
  `funcEvalMakeExceptions` (true), `funcEvalCallBudget` (64), `funcEvalBoxStructCopies` (true),
  `enableSetElementWrites` (true), `enableDebugConsoleAssignment` (false), `enableWriteMemory`
  (true), `logging.failedBreakpointConditions` (false). CONFIGURATION.md names the question each
  answers. Open: the names are the agent's; a non-boolean `logging.*` now refuses the launch (was a
  silent default); `funcEvalBoxStructCopies: false` also refuses boxing an in-place struct where an
  object is taken; vscode-smoke covers the defaults only.
- **The evaluate latency regression, found and fixed** (`909f2d1`): `632dd34` (2026-10-26, member
  lookup by the static type) ran an interface check before every chain walk that decoded every
  earlier local's type to find one slot. `chain.Next.Name` A/B: 0.30 ms (`c7215c9`), 0.63
  (`5816c05`), 0.335 fixed. `bench_adapters.py --hexdbg A=PATH --hexdbg B=PATH --rounds --reps` is
  the A/B mode.

**State on `f483377`:** `cargo test --release` **610 of 610**; vscode-smoke **239/239**; **run13
(linux-x64, whole suite) 46 of 46, nothing to triage**; `test_diffing` all controls pass.
COMPARISON.md re-measured after the fix: **hexdbg ahead on every efficiency row** (first stop 56 ms
vs 135 / 686; `chain.Next.Name` 0.29 ms vs 0.81 / 3.42; 28 MB after 10,000 conditional hits vs
279 / 295).

**Next, in order:**
1. The user's answers on wave 4's open points (setting names; `logging.*` strictness; the box
   refusal's scope); a smoke check for one non-default setting (the `capabilities` withdrawal).
2. The Mac (and Windows when it comes): pull, `cargo build --release`, `cargo test`, vscode-smoke,
   the whole suite -- expect today's rows to need platform shapes; the `stepping` race's osx shapes;
   re-measure the removed test serialisation there (the `gates.rs` crash was macOS).
3. The three-platform stale prune: `linq` 114 stale of 1,910 here and 4,955 linux-only entries
   suite-wide (difftest README "Stale adjudications"); needs the osx and win archives beside
   `captures-linux-x64.zip`.
4. Still refused by name: `Where(..).ToList()`/`ToArray()` (`Unsafe.As`, a placeholder: the user's
   call); two lambdas compared; decimal `CompareTo` under `never` (`Type.get_TypeHandle`, decided
   refused); a `T?` returned to an `object`/interface delegate; throws from the engine's own reads
   carry no object (decided: a gap).
5. Open questions, each with a recorded default: a raw view for objects (VS's `, raw`) now that
   `<` fields are hidden; question 14 stage 2 (a "Results View" for a chain that ends at a built
   object); a committed `Generated` difftest scenario; the agent surface's defaults (question 8);
   LICENSE and the Open VSX namespace (question 13).

## Cloud session, 2026-10-26 (linux-x64) -- start here

Branch `ccr-dd15b025-18p34d` (off `main` at `796e76d`, the Mac branch merged as PR #3), all
pushed; **not yet merged to `main`** (the user's call). Eleven agent worktrees, merged one by one.
**Windows is deferred** by the user ("some day"); the older fourteen questions below wait.

**Decided by the user 2026-10-26** (wip/throws' open questions): **a breakpoint condition that
throws behaves as vsdbg's does** (it stops and says what the condition threw; Microsoft's "Use the
right type of breakpoint" page; vscode-csharp#2683 quotes the Debug Console line), and **difftest
records `presentationHint`**.

**State on ``5a3f93e``:** `cargo test --release` **549 of 549 green in one full run** (first try,
after the test-suite fixes below); vscode-smoke **238/238**; `test_diffing` all controls pass;
**run10 (linux-x64, whole suite): 46 of 46 green, no re-run**. Earlier today: run8 45/45 on `36075b8`, run9
46/46 on `1a3d24e` (`enumerators` new).

**Built and merged today** (each with tests that fail with it off, each answer checked against the
.NET 10 compiler and runtime, every re-opened row triaged per class with fingerprinted entries):
- **A throw answered as a throw** (`wip/throws-2026-10-25`, taken): `success: true`,
  `'<expr>' threw an exception of type 'X'`, `failedEvaluation`, the exception expandable when the
  program threw it. Typed throws: a failed reference cast, an empty-sequence `Max`, a `switch` with
  no arm, a built array's index, a lambda body's throw (`delegate_threw`, incl. a chain through a
  null), `(int)noneInt`, **a property row whose getter throws** (Roslyn ResultProvider's text),
  **a throwing type initializer** (`TypeInitializationException`, remembered per session). A
  throwing breakpoint condition names its throw. difftest captures `presentationHint`.
- **Binder:** boxing in argument conversion; casts to reference types (CS0030 verbatim);
  `System.Array`'s members on arrays; member lookup by the static type (`iterator.Current`);
  inference: nullable type arguments, an array argument (`Array.FindIndex(prices, p => p > 2)`),
  a call in a lambda body (`Select(n => n.ToString())`), `!!0?` from a `U?`; CS0019/CS0023 for
  `((object)5) + 1`; `GetValue(2)`; `LongLength` under `never` refused in words. Wrong answers
  fixed: `numbers is IList<int>` was false; `p is > 2` at a decimal lambda parameter was -1.
- **LINQ aggregates:** `Object.GetType()` on a built object (question 14), so `Sum`/`Max`/`Min`/
  `Average` over `Where`/`Select`/`Take`/`Skip`; static abstract interface members dispatched.
- **Lambda parameters** of any value type: decimal, `int?` (with `HasValue`, `Value`,
  `GetValueOrDefault`), `DateTime` and user structs (members, calls, the type's operators, inside
  `&&`/`||`); a lambda answering a struct, its own or one read from a live object, as a read-only
  copy.
- **Nullable:** C#'s lifted operators everywhere, three-valued `bool?`, CS0019/CS0023/CS0173 and
  CS0030 verbatim; a `T?` renders as its value (was `{12}`); casts to `T?`; a `T?` passed on.
- **Computed primitives:** `CompareTo`/`Equals`/`GetHashCode` answered by interpreting CoreLib's
  own body with the value as `this` (question (i) below).
- **difftest:** scenario `enumerators`, rows in `basics`/`linq`/`generics`/`members`; the path
  fold covers native libraries and the Linux loader's extensionless probe lines (a sharpdbg
  `DllNotFoundException` row had fingerprinted an agent's checkout path).
- **Test suite under load** (every agent hit these): one cross-process lock around every corpus
  build (`tests/common/build.rs`, `std::fs::File::lock` -- **needs Rust 1.89+ on the Mac and
  Windows**), the smoke debuggee built on demand, `step_returns`/`async_void` launch one at a
  time, `children`' precondition is the child's `Main`; and an engine fix it exposed: **a launched
  program's last output is relayed before `exited`/`terminated`** (was overtaken, DAP-visible).

**Next, in order:**
1. Merge `ccr-dd15b025-18p34d` to `main` (the user's call). On the Mac (and Windows when it
   comes): `cargo build --release`, `cargo test`, vscode-smoke, whole suite; expect today's new
   rows to need their platform shapes (dates, `DllNotFoundException` text) triaged per class.
2. `difftest --stale`: `linq.json` carries stale entries from today's corpus reorders (breakpoint
   lines 205/176, 221/188, old local paths). Prune across all three platforms' dumps, not one.
3. Unexplained, from the test-suite agent: a launch occasionally gets no first stop within 60 s
   under load; the stalled debuggee held ~20 inherited `clr-debug-pipe-*` FIFO handles from
   earlier sessions in the same test process (opened inheritable; `ICorDebug::Terminate` does not
   close them). A plausible root cause of "two ICorDebug sessions in one process collide"
   (`gates.rs`); unproven. `0x80131C08` not yet decoded. `agent.rs` leaves ~2 orphaned
   `Agent.dll` debuggees per run. `difftest/run.py` builds corpora without the lock (don't run it
   alongside `cargo test`). `crates/engine/build.rs` has no `rerun-if-changed` (every edit
   rebuilds the engine).
4. Still refused by name (each recorded in EVALUATOR.md): a lambda returning `T?`; members of a
   `T?` parameter beyond `HasValue`/`Value`/`GetValueOrDefault`; a cast to `T?` followed by a
   member; boxing a computed `T?`; `OrderBy(..)` then an aggregate (question (d)); decimal
   `CompareTo` inside a lambda under `never` (`Type.get_TypeHandle` placeholder); a null answer's
   `type` reads `object`.
5. The questions below, then `wip/spans-2026-10-24/` (old question 1).

**Questions from today (none blocks; each has a recorded default):**
(a) vsdbg also writes a failed condition to the Debug Console; hexdbg says it only on the
breakpoint -- add the console line? (b) a throw's `type` is the exception's alone; VS reads
`int {System.Exception}` (for a row the declared type is known) -- switch? (c) delete
`wip/throws-2026-10-25/` now it has landed? (d) `OrderBy(..).Max()`: answer `ceq` of a lambda the
expression wrote against a program delegate as `false` (it can never be the same object)? It
unlocks aggregates after OrderBy. (e) hexdbg lists an iterator's compiler-generated fields
(`<>1__state`, ...); netcoredbg hides every `<`-named field -- hide them? (recorded gap on hexdbg)
(f) `namedVariables` on a throw's reference? (g) a getter the interpreter runs alone throws with
no exception object to open (VS would have one) -- acceptable as a recorded gap? (h) interpreting a
framework struct's own methods on a computed primitive (`7.CompareTo(5)`) -- acceptable as a
standing rule under "never made in the program"?

## Mac session, 2026-10-25 (osx-arm64, and linux-arm64 in Docker) -- start here

Branch `mac-2026-10-25` (off `main` at `901bd34`, not pushed). The cloud session's work, run on
the Mac for the first time since 2026-10-04. **Found and fixed (`31ddcb3`):**
- **arm64 disassembly named no call target**, so `cargo test`'s three live `disasm` tests failed
  here (501 of 504). The arm64 JIT calls through a register (`mov`/`movk`, `ldr`, `blr`; a
  precode's `ldr`, `br`), which the decoder written against x64 never followed. Now each
  register's known value is followed through a straight run of code; `blr`/`br` names its cell.
- **Child processes never worked on macOS**: the watcher polled `ps` every 50 ms, and on the M4
  the parent, its child and the child's exit fit between two looks. Now libproc
  (`proc_listchildpids`, `proc_pidinfo`) at 1 ms as on Linux, `lsof` rate-limited. Tests on.
- **Exit codes on macOS** (were 0): a kqueue `NOTE_EXITSTATUS` filter on the launched pid.
- **Attach to a process paused at startup on macOS**: `KERN_PROCARGS2`, the transport pipe's
  absence, the socket `$TMPDIR/dotnet-diagnostic-<pid>-<start seconds>-socket` (measured).

**Numbers:** `cargo test` **513** green on osx-arm64, warning-free, and **513** green in the
linux-arm64 container from a clean clone (so the arm64 decoder holds on Linux too);
vscode-smoke **237/237** on the Mac (paused attach and children now run there); **run8** on the
Mac **45 of 45** after one entry (`usings`, the Mac-culture DateTime, `f0ddff1`); the container
suite (`ci_local --docker`, which rebuilt its image: CoreLib 10.0.13 now) 41 of 45, the four
two recorded causes in linux-arm64 shapes, and the osx-vs-linux-arm64 axis five classes
(`b722634`): both green. Archives packed (`captures-{osx,linux}-arm64.zip`; the 10-04
generation kept as `-2026-10-04.zip`).

**Next, in order:** merge `mac-2026-10-25` (the user's call); Windows: pull, `cargo build
--release`, `cargo test`, vscode-smoke, run8, and the win-vs-osx axis -- the last item-5 platform
left. Then the cloud list below from item 2.

## Session end, 2026-10-25 (cloud, linux-x64) -- start here

Branch `ccr-5f45fa7f-cxdpzh`, everything merged is pushed. The session was stopped by the user
after the overnight run (the summary below is everything it built). **State:** `cargo test`
**510** green on `f0d8456` (`--no-fail-fast`; `funceval_conversions::a_set_runs_the_operator_csharp_picks`
timed out once under three agents' load and passed twice alone); vscode-smoke **237/237**
(sixteen sessions); the extension's VS Code test **22/22**; every scenario touched since the last
whole-suite run is green live (listed below). **The last whole-suite run is run7** (42 of 42 on
`75be068`); run8 was started on `ceaed39` and stopped after 3 of 46 at the session's end, all
green -- **do run8 first** on whichever machine resumes (`cargo build --release` first; four
scenarios are new since run7: `nodeviews`, `modern`, `asyncvoid`, and the Enumerators corpus
has none yet).

**For a reader new to the project:** `hexdbg/FEATURES.md` (what works, with its limits) and
`hexdbg/COMPARISON.md` (measured against netcoredbg and sharpdbg, 2026-10-25,
`difftest/tools/bench_adapters.py`).

**Next, in order:**
1. Run the whole suite (run8) and triage what moved, per class.
2. Take or leave `wip/throws-2026-10-25/` (the throw shape, §8 q4 -- the rule is the user's own,
   recorded; the work is unverified after its merge; its README says how). Then its follow-ups:
   `walked::threw` as a typed throw, `SwitchExpressionException` as a throw.
3. The four binder defects queued below ("Found 2026-10-25"): boxing in argument conversion,
   casts to reference types, `System.Array` members on arrays, member lookup by the static type
   (corpus `Enumerators`). An agent was started on them and stopped before its first commit.
4. `Object.GetType()` on an object the interpretation built, as the user decided 2026-10-25
   (question 14; EVALUATOR.md §8, the LINQ intermediates entry): unlocks `Sum`/`Max`/`Min`/
   `Average` over an iterator. Each answer checked against the .NET 10 compiler and runtime,
   tests failing with it off, `linq` re-triaged.
5. The other platforms: Windows and the Mac pull this branch, `cargo build --release`,
   `cargo test`, vscode-smoke, and their own whole-suite runs -- tonight was linux-x64 only, and
   several features say "Linux" (exit codes, paused attach, child processes, `console:
   integratedTerminal`).
6. The questions below (fourteen open; 14 decided), then `wip/spans-2026-10-24/` (question 1).

## Morning summary, 2026-10-25 (the overnight session; details in the wave paragraphs below)

Branch `ccr-5f45fa7f-cxdpzh`, everything merged and pushed. **Built overnight**, each with
engine tests that fail with it switched off, its record in ROADMAP / DESIGN / EVALUATOR /
difftest README, and vscode-smoke checks where it is DAP surface:

- **DAP surface:** value formatting (`format.hex`, `, h` `, d` `, nq`); completions;
  step-in targets; modules / loaded sources / embedded and **SourceLink** sources; a
  **symbol-server client**; set next statement (goto); **restartFrame** (top frame) and
  **restart** (same session); **cancel**; **inline (column) breakpoints**;
  **readMemory / writeMemory / memoryReference**; **disassemble**, instruction stepping and
  instruction breakpoints; **async causality stacks** (`[Async]` frames); **`$returnValue`
  rows after a step over**; exceptionInfo `stackTrace`; console lines for exceptions thrown.
- **Launch / attach:** `sourceFileMap`; `envFile`; `console: integratedTerminal`
  (runInTerminal); attach by `processName`; attach to a process **paused at startup**;
  **child-process debugging** (`autoAttachChildProcesses`, opt-in); real **exit codes** on
  Linux; **`hexdbg --server`** (DAP over TCP). Every setting: `hexdbg/CONFIGURATION.md`.
- **Evaluator:** user-defined implicit conversions in a set; **user-defined operators**;
  **null-conditional `?.` `?[` and `??`**; struct copies (read-only, the user's choice) with
  their properties, `ToString` and calls; enums by name; program `Type` identity; a false
  "the call threw NullReferenceException" fixed (an uninitialised comparer static).
- **Agent surface (experimental):** `Request::Snapshot`, `Request::Trace`, `hexdbg mcp`
  (DESIGN.md §11).
- **Fixed on the way:** a stdio race the cancel thread exposed (the debuggee's EOF taken as
  the client's); stale diagnostics sockets after a pid reuse; attach-by-name tests colliding
  with other checkouts' processes; MCP arguments silently dropped.

**Numbers:** `cargo test` 453 green on `9686ee4` (full run); vscode-smoke **224/224** in
fourteen sessions on `be8efa6`; whole difftest suite **42 of 42 green twice** (run6 on
`265d64d`, run7 on `75be068`); after the step-over return values merged, `stepping`,
`nc-stepping`, `nc-asyncstepping`, `nc-break` green (`stepping` on a re-run: the first hit the
recorded netcoredbg net10-vs-net9 continuation race).

**Later the same night (merged, pushed):** **`noDebug`** -- VS Code's Ctrl+F5 used to debug the
program and stop at its breakpoints; it now runs it plainly (`crates/hexdbg/src/nodebug.rs`).
Settings the adapter does not read are now **named on the console** instead of silently
dropped (CONFIGURATION.md said they refused the launch, which was false). **The VS Code
extension, first cut** (ROADMAP Phase 8, `vscode-extension/`): the schema checked against the
adapter's settings list, a process picker, F5 with no launch.json building the project, a
3.3 MB `.vsix` bundling the adapter and dbgshim, and `pipeTransport` (ssh / docker exec) with
`pickRemoteProcess`. **Walked collection views** (agent): `LinkedList`, `SortedSet`,
`SortedDictionary`, `ImmutableList`/`Dictionary`/`Array`, `ConcurrentDictionary`/`Queue`/`Stack`
and `ArraySegment`, read field by field, so they show the same under every `funcEval` mode; new
scenario `nodeviews`. **A modern-C# bug hunt** (agent): a switch-expression breakpoint that never
stopped, local functions missing from step-in targets, a step out of a resumed async method that
landed in the awaited method, async-iterator steps, and a rethrown exception's throw site; new
scenario `modern`. **Evaluator staples** (agent): **LINQ chains through their intermediates**
(EVALUATOR.md §8 q8 stage 1 as written: `people.OrderBy(p => p.Age).First().Name`,
`people.Where(..).Select(p => p.Name).First()`, `list.FindAll(..).Count`; a chain that *ends* at
a built object is still refused), lambda return-type inference over classes, `nameof`,
`default`, interpolated strings, `x is T`, array creation inside a chain, tuple literals.
Logpoint holes take `, h` / `, nq`; four stale ROADMAP §4A rows corrected. Numbers after these
merges (`4898f4d`): `cargo test` **490** green; vscode-smoke **232/232** (fifteen sessions); the
extension's own VS Code test **20/20**; live and green on the merged binaries: `modern`,
`stepping`, `asynciter`, `asyncchain`, `basics`, `gates`, `graphs`, `linq`, `collections`,
`display`, `views`, `generics`, `members`, `shapes`, `comparer`, `nodeviews`, `nc-evaluate`,
`nc-extensionmethods`, `nc-evalarraysindexers`, `nc-generic`, `nc-nojmcasyncstepping`,
`nc-stepping`, `nc-breakpoint`, `nc-srcbreakpointresolve`, `nc-exceptionbreakpoint`,
`nc-unhandledexception`, and `nc-asyncstepping` on a re-run (the first run's netcoredbg net9 arm
timed out at its third step, oracle against oracle, under three agents' builds).

**Later still (merged, pushed):** **walked views, second batch** (agent): indexing through the
views from fields (`seg[0]`, `immList[3]`, `immArray[2]`, past either end the indexer's own
exception), key lookups on `ConcurrentDictionary`/`SortedDictionary` under the recorded comparer
rule, `ImmutableSortedSet`, `ImmutableHashSet`, `ConcurrentBag`, `Dictionary.Keys`/`Values`;
**a delegate's value links to its lambda** (DAP `valueLocationReference`/`locations`: VS Code
renders `twice` as a link that opens `v => v * 2`); an offer that named **"the type initializer
of 'nint'"**, which does not exist, now says what is missing (18 rows re-triaged, same verdict);
the extension's **`debugServer`** (a live `hexdbg --server` through `ssh -L`) and a
**`hexdbg: build`** task; **`tools/package_release.py`** (the adapter's own archive, checked
unpacked with no NuGet cache); a **conditional breakpoint's per-hit cost measured** (~1 ms, of
which `GetActiveFrame` is 0.6 ms -- the runtime's, every ICorDebug debugger pays it; ROADMAP §4A).
**Patterns** (agent): `is null`, `is not`, type and declaration patterns with C#'s
definite assignment, `and`/`or`/`not`, relational and property patterns, and `switch`
expressions with `when` -- 1,536 expressions agree with Roslyn's parser, 342 answers checked
against the .NET 10 compiler; positional, list and slice patterns refused by name. **An
exception escaping `async void` is now user-unhandled** (the PDB's async catch offset; new
scenario `asyncvoid`, where both oracles miss the stop). `cargo test` **510** green on `f0d8456`;
vscode-smoke **237/237** (sixteen sessions); the extension's test **22/22**.
The throw presentation (EVALUATOR.md §8 q4) was stopped by the user at the session's end, before
its merge was re-verified: held as `wip/throws-2026-10-25/` (a patch on `0de19df`, a README on
what was and was not verified, how to take it).

**Waiting for you:** the questions in "Questions waiting for the user" below -- none
blocks anything merged; each default is recorded where it was chosen.


**Overnight 2026-10-24/25 (cloud, linux-x64, the user asleep; coordinator plus agents in
worktrees).** Built and merged, each with engine tests failing before and the record in its
document: **value formatting** (DAP `format.hex`, watch specifiers `, h` `, d` `, nq`);
**completions**; **stepInTargets**; **modules / loadedSources / source** (embedded sources
read from the PDB; corpus `Embedded`); **set next statement** (`gotoTargets`/`goto`, corpus
`Goto`); the **same dropped-member wrong answer at a chain's root** (a computed static
property) fixed. `cargo test` 370, vscode-smoke 133/133 (seven sessions). **Held for the
user:** `wip/spans-2026-10-24/` -- two more JIT placeholders answered (`GetArrayDataReference`,
`Unsafe.Add`), which crosses the 2026-09-24 decision "the rest stay refused"; its README says
how to take or leave it. Later entries of this paragraph's night follow below as they merge.

**Overnight, second wave (merged, pushed):** whole suite **41 of 41** on wave 1 (run5). Then:
**DAP `cancel`** (a reader thread; a running func-eval aborted as at its timeout, a queued
read-only request refused) -- which exposed a race the single-threaded loop had hidden (a
launch's stdio swap let the reader take the debuggee's EOF as the client's; the protocol now
reads and writes through duplicated handles); **`sourceFileMap`**; **`console:
integratedTerminal`** (`runInTerminal` with a launcher that execs the program once the engine
is registered for its startup; Unix; corpus `Terminal`); **`exceptionInfo` `stackTrace`**
under `always`; **readMemory / writeMemory / memoryReference** (agent; writeMemory accepted
only inside a primitive value this stop has shown -- **the user's call whether writeMemory
should be offered at all**; dropping the capability switches it off). `cargo test` 379+ green,
vscode-smoke **165/165** (ten sessions).

**Overnight, third wave (merged, pushed):** **user-defined operators** in the evaluator (agent;
C# 12.4.4-12.4.6 binding, every answer checked against the .NET 10 compiler; `nc-evaluate` 159
divergences closed per arm, two classes triaged); **a struct copy's properties, `ToString`,
methods, and a copy as argument or operand** (agent; under `always` a copy can be boxed as a
call's argument by the existing step-5 escalation -- **flagged for the user**: it is how every
struct argument is made, but say if it crosses "never made in the program"); **async causality
stacks** (agent; `[Async]` caller frames read off the heap, new scenario `asyncchain`);
**exit codes on Linux** (an interposed `waitpid`, as netcoredbg does); **`envFile`**;
**inline (column) breakpoints**; **console lines for exceptions thrown** (vsdbg's
`logging.exceptions`; `logging.moduleLoad` off by default here). The container restarted once,
out of memory, with five agents building at once; agents resumed from their worktrees, now at
most three at a time. difftest: `nc-evaluate`, `views`, `graphs`, `generics`, `gates` green on
the merges.

**Overnight, fourth wave (merged, pushed):** **SourceLink and a symbol-server client** (agent;
both off by default, `sourceLinkOptions` / `symbolOptions` as the C# extension names them,
checksums verified; verified live against a NuGet package's GitHub source and CoreLib's PDB from
msdl); **`disassemble`, `instructionPointerReference`, instruction stepping and instruction
breakpoints** (agent; iced-x86 / yaxpeax-arm, arm64 unrun); **`restartFrame`** for the top frame
(a deeper frame refused: ICorDebug cannot drop frames). `cargo test` **427**, vscode-smoke
**204/204** (thirteen sessions). The attach-by-name tests now run a copy named for the run (an
agent's concurrent smoke run's `Smoke` was a second match). The disk filled once with agents'
build directories; merged agents' `target/` folders are deleted.

**Overnight, fifth wave (merged, pushed):** whole suite **42 of 42 green** (run6) on the
fourth wave; then **the agent surface, experimental** (agent; ROADMAP §5: `Request::Snapshot` --
a frame's locals to a depth, cut to a character budget, read through the same `variables` path
as the DAP tree, byte-for-byte; `Request::Trace` -- a line's hits collected as a table without
visible stops, cells through the logpoint evaluator; `hexdbg mcp`, an MCP server over stdio with
seven tools; DESIGN.md §11); **attach to a process paused at startup**
(`DOTNET_DefaultDiagnosticPortSuspend=1`: registered for its runtime's startup, released with the
diagnostics protocol's `ResumeRuntime`, caught before its first line); **`hexdbg --server[=PORT]`**
(DAP over TCP, loopback); symbol-server misses remembered for a day; managed data breakpoints
found to be Windows-only in the runtime source. vscode-smoke **207/207**.

**Then:** **DAP `restart` in the same session** (`supportsRestartRequest`; VS Code's restart is
now the request, not a new adapter); **null-conditional `?.` / `?[`, `??` over a class, and an
operator inside a primitive expression** (agent; every answer checked against the .NET 10
compiler; `nc-evaluate` 88 more divergences closed per arm -- the Phase 1 catch-all now covers no
row an oracle answers). `cargo test` 437+ green, vscode-smoke 207/207.

**Then:** **child-process debugging** (agent; `autoAttachChildProcesses`, opt-in: a .NET child
the program starts is held at its runtime's startup and VS Code opens a child session through
`startDebugging`, which stops on the child's first line; Linux); **a false "the call threw
NullReferenceException" fixed** (`small[1]` on a `Dictionary<int,string>` under `onRequest`,
where `EqualityComparer<int>` was loaded but never initialised: now offered as one initializer
away; corpus `Preloaded`; seven evaluator scenarios live, green, no row moved). vscode-smoke
**222/222** (fourteen sessions).

**Found tonight, queued for the next evaluator agent (measured on the Linq corpus and a
scratch program, alt build of `e9ff1c5`):** (1) a LINQ chain refuses at its *intermediate*:
`nums.Where(n => n > 2).Sum()`, `people.Where(...).Select(...).ToList()` (ROADMAP §4B's own
verification target), `big.Take(3).ToArray()` -- "its result is a new
`ListWhereIterator<int>` that this evaluation built ... not shown". EVALUATOR.md §8 question 8
admits exactly this as stage 1 ("the iterator `Where` returns to `Count`"); the binder walks a
chain link by link, so the iterator is treated as a final result. A defect against the recorded
design, not a new decision. (2) `people.Select(p => p.Age).Max()` and `people.OrderBy(p =>
p.Age)`: "the type arguments for method ... cannot be inferred" -- an inference gap (C# 12.6.3,
the lambda's return type as an output type). (3) `people.Count(p => ...)` on an array or a list
stops at `GetArrayDataReference`, the held placeholder (question 1 below). Performance probed
on the same program: an 802-frame stack in 8 ms, a 200,000-element list's first page in under
1 ms, a 50,000-entry dictionary's in 2 ms.

**Found 2026-10-25, queued for the next evaluator agent (binder; after the patterns work
merges):** (1) a false CS1503 -- `Basics.Probes.Id<object>(7)` refused "cannot convert from
'int' to 'object'", where C# boxes (§10.2.9); (2) a cast to a reference type, `(object)5`,
`((System.Collections.IEnumerable)numbers).GetEnumerator()`, falls to the old "Phase 1
supports identifiers..." catch-all; (3) `System.Array`'s members are not bound on an array
(`numbers.GetEnumerator()`: "'int[]' does not contain a definition"); (4) member lookup ignores
the static type: `iterator.Current` on an `IEnumerator` local holding a compiler-generated
iterator is refused "does not contain a field named 'Current'", where C# binds the interface
property and dispatches to the explicit implementation `System.Collections.IEnumerator.Current`.
Measured on corpus `Basics` (`probe`) and the new corpus `Enumerators` (`current`), where
`boxed.Current` already answers 4.

**Questions waiting for the user (none blocks anything merged):**
1. `wip/spans-2026-10-24/` -- two more JIT placeholders, which cross "the rest stay refused".
2. writeMemory: offered, but only inside a primitive value the stop has shown. Keep, or drop the capability?
3. A struct copy under `always` can be boxed as a call's argument (the existing step-5 escalation). Does that cross "never made in the program"?
4. SourceLink: fetch by default (vsdbg does)? It is off. And the new dependency tree (`ureq`, rustls, ring; `iced-x86`, `yaxpeax-arm`) -- acceptable?
5. `logging.moduleLoad` defaults to off here (vsdbg: on); `logging.exceptions` on.
6. Disassembly: `symbol` carries the containing method and a call target goes in the text, as VS shows it; just-my-code does not apply at instruction granularity.
7. The listing call budget (64, `graphs`' `TargetSite` spends 74) -- still open from before.
8. The agent surface (ROADMAP §5), experimental, merged: its tool names and set (`launch`,
   `set_breakpoint`, `continue`, `snapshot`, `evaluate`, `trace`, `terminate`; add `step`,
   `clear_breakpoints`, `threads`, `exception_info`?); `launch` stopping at entry by default; the
   snapshot text format and defaults (3 frames, depth 1, 8,000 characters, 50 children, 400 per
   value); a trace leaving the program stopped at `max_hits` (default 100); refused cells as
   `<error: ...>`; MCP `evaluate` counting as an explicit request (`repl`) and a snapshot as an
   implicit read; structured rows (`structuredContent`). DESIGN.md §11.
11. `autoAttachChildProcesses` defaults to off (js-debug's defaults to on; vsdbg has none). A child
   of a launched program is terminated with it on disconnect, one of an attached program detached.
10. difftest verdicts: netcoredbg's `error CS0019: ` prefix on an identical refusal is `expected`
   in the user-defined-operators rows and `gap` (on hexdbg) in the neighbouring `??` rows of
   `nc-evaluate.json` -- one cause, two verdicts. Which should both be?
9. Assignment in the Debug Console (`x = 5`): EVALUATOR.md says "no assignment inside expressions
   beyond what `setExpression` already routes to `set`" -- routing a top-level assignment typed in
   the REPL to that same `set` is the user's call.
12. A rethrown exception's throw site (the bug hunt's fifth fix, `614d3a5`): under `onRequest`
   and `never`, `exceptionInfo` now gives the stack trace from the exception's own recorded frames
   (`ICorDebugExceptionObjectValue::EnumerateExceptionCallStack` -- read, nothing runs), where
   `render.rs` used to document that nothing is put in its place. The agent read the rule as
   "never rebuild from the stop's frames", which this does not do. Keep it? Reverting `614d3a5`
   alone undoes it.
13. The VS Code extension (`vscode-extension/`): the publisher name `hexdbg` is a placeholder
   until you claim an Open VSX namespace; the repo has no LICENSE file (the crates say MIT, and
   so does `package.json`; the copyright line is yours to write); nothing is published.
14. ~~`Object.GetType()` on an object the evaluation built~~ **Decided by the user 2026-10-25:
   answer it in the interpreter** (option (a): a type value comparable by identity, a fourth
   intrinsic family and nothing wider; nothing run or made in the program). Not built; it is
   item 4 of "Next, in order" above. Still open alongside it: **stage 2**, how a chain that
   *ends* at a built object (`nums.Where(...)`) is shown -- the recommendation on record is a
   read-only "Results View" enumerated by the interpreter. And recorded as a planned, opt-in
   phase, not decided: "run it in my app" (compile the expression, load it into the program,
   run it there) for an explicit request. EVALUATOR.md §8, the LINQ intermediates entry.
15. `SortedSet<T>` / `HashSet<T>` elements are writable through their views (`setVariable`), though a
   write breaks the set's order or hashing; the immutable sets' and dictionaries' keys are refused for
   that reason. Refuse these too?

**Resume point, 2026-10-24, end of session (cloud, linux-x64):** branch `ccr-5f45fa7f-cxdpzh`, green:
whole suite **41 of 41** on the final engine (`a1b6243`), `cargo test` **348**, vscode-smoke
104/104. Since the paragraph below: the struct copy shown read-only (the user's choice), enums by
name, display fragments with arguments or operators (merged from an agent's worktree), and the
wrong answer that work found (a member after a computed property was dropped) fixed.

**Earlier the same day:**
The 2026-10-20 bug-fix pass (the `wip/` patches) is applied, verified and the folder removed;
four follow-ups built and triaged on top (below). `cargo test` **340**, warning-free;
`test_diffing` all controls; whole suite green after triage (last full run 39 of 41, the two
that moved triaged and confirmed live); vscode-smoke 104/104. **Next, in order:** (1) ~~the
user's call on rendering a struct copy~~ decided and built (below); (2) a lambda as a delegate in the program -- the wall that six `linq` always-arm rows now
stop at (`GetArrayDataReference` with the lambda in every enclosing frame); (3) a listing's
call budget (`graphs`' `TargetSite` listing spends 74 of 64); (4) ~~display fragments with
arguments or operators~~ built 2026-10-24 by an agent in a worktree, merged (`cecceb2`), and the
wrong answer it found fixed (`e953173`); (5) the other machines re-dump (they have none of 2026-10-20's or
today's rows).

**Latest: 2026-10-24 (linux-x64): four follow-ups.** EVALUATOR.md section 8 question 10,
"Built 2026-10-24", has the record; difftest/README.md "Four follow-ups" the harness half.
(1) **A user-defined implicit conversion in a set** (`eval/conversion.rs`, C# 10.5.4's
choice, made in the program; a `decimal` argument made as a box): every assignment
`nc-variables` makes was checked against the .NET 10 compiler -- hexdbg performs exactly the
24 C# accepts with C#'s values and refuses the 8 it rejects; netcoredbg performs 11. (2) **A
struct in place boxed where an object is taken** (`myInts[1].GetHashCode()` threw NRE). (3)
**Logpoint holes rendered** as an evaluate renders (`ToString`, `[DebuggerDisplay]`) under
`onRequest`/`always`. (4) **A program `Type` compared with a type handle** (`m_handle` ->
`ICorDebugProcess5::GetTypeForTypeID`): `linq`'s `Sum`/`Max`/`Min`/`words.Count(...)` answer
sharpdbg's values. Triage: `nc-variables` 168 entries, `linq` 9 rows, `graphs` 15 rows, each by
class. Two read-only agents scoped Type identity (built as item 4, its row movement predicted
and then measured) and a struct a made call returns; the latter found lifting
`struct_return` alone moves **no** recorded row (below).

**Decided by the user and built, 2026-10-24 -- a struct copy the interpreter holds is shown
read-only** (option (a): its display and fields, a write into it refused with C#'s CS1612, as
Visual Studio refuses it; nothing made in the program). Also an enum a getter returns, by
name. EVALUATOR.md section 8 question 10, "Built 2026-10-24 ... a struct copy". `cargo test`
343. The `dictmsmi` always rows now agree with both oracles. Not done with a copy: its
properties, a `ToString` on it, passing it on (argument, receiver, operand). (The scoping
also found, from runtime source only, that a made call's struct return comes back boxed in a
strong handle; unmeasured, and it needs the three-machine probe matrix before anything relies
on it.)

**Latest: 2026-10-20 (linux-x64): the user's two decisions merged (`fd75ab8`..`75e1d86`) and
`captures-linux-x64` re-dumped whole on them (the always arm in seventeen scenarios): 41 of
41 green with nothing to triage.** Checked on the merge first: `cargo test` 317,
warning-free, `test_diffing` all controls, vscode-smoke 104/104. The `bf0193b` generation
kept aside. In progress: the wrong `IsCollectible` answer and the interpreter refusals found
with it.

**Decided 2026-10-20 by the user (EVALUATOR.md §8 q10):** (1) a call proved to write to the
program as a side effect of a read (`Exception.Data`, `TargetSite`, `Dictionary.Keys`/`Values`,
the netcoredbg#238 class) is made under `always`, offered as a lazy node under `onRequest`,
never under `never`; (2) a breakpoint condition is the user's own request and may make calls
under `onRequest` and `always` (a logpoint's holes follow it by the same reasoning, not asked
separately). **Both built 2026-10-20** (the entry below).

**Latest: 2026-10-20 (linux-x64): the user's two decisions built.** EVALUATOR.md section 8
question 10 ("Built ... the user's two decisions") has the record, difftest/README.md the
harness half. **Writing calls**: escalation takes a frame that reached a store like any other
-- made under `always` (implicit reads too), offered under `onRequest` by name and saying it
writes, made by the expansion or a `repl` evaluate, never under `never` (the old store refusal
word for word); rendering the same; no "not decided" text left (257 + 54 rows -> 0). The
program is left as the oracles leave it (`_data`, `_source`, `_exceptionMethod`,
`_methodBase` filled) and stays alive; the `Delegate.Method` regression passes. **Conditions
and logpoint holes** are requests under `onRequest`/`always`: `bookkeeping` hands the hit to
`handle_event`, which runs the gates with the process in hand (`gates_with_calls`); a hit on
another thread during a func-eval is deferred and its gates run before the process resumes
(measured with two threads, stable); a step over a conditioned breakpoint is undisturbed.
Per hit: 1.6 ms interpreted, **6.2-6.8 ms** with a call; a slow condition stops after the
timeout (1.03 s at 500 ms), one long native wait after the primitive's 6.5 s bound. `cargo
test` 311 -> **317**, warning-free. difftest: `gates` gains two conditions that make a call
and a logpoint hole (all three oracles agree: stop at `dequeue1`, not `dequeue2`); five
scenarios moved, recorded by class; the always arm added to **`basics`** (seventeen
scenarios); **763 rows newly agree with netcoredbg and 415 with sharpdbg under `always`**.
**Found:** `graphs`' unscoped `TargetSite`/`_exceptionMethod` rules had come to bless 373
hexdbg rows -- scoped to the oracle pairings, the rows judged by class -- among them a **wrong
answer, `IsCollectible` true** (recorded `gap`, not fixed) and three interpreter refusals.
`test_diffing` 202, vscode-smoke **104/104** (a condition that makes a call, holding and not).
Whole suite on the triaged tree (07:31Z-07:56Z): 40 of 41, `graphs` re-opening one row whose
value embeds `m_handle`'s per-run pointer -- a narrow path rule -- then `graphs`, `gates`,
`basics` live: green. Commits `fd75ab8` (engine), `672a255` (difftest, smoke), and the docs.
**Not done:** `IsCollectible` and the three refusals; logpoint holes still render with plain
`describe` (no `ToString`); the earlier follow-ups (op_Implicit, a struct a made call returns,
`dictmims`' `ceq`, `DateTime.MaxValue`); the other machines re-dump.

**Latest: 2026-10-20 (linux-x64): step 5 merged (`b925546`..`9030155`) and
`captures-linux-x64` re-dumped whole on it (the always arm in sixteen scenarios): 41 of 41
green with nothing to triage.** Checked on the merge first: `cargo test` 311, warning-free,
`test_diffing` all controls, vscode-smoke 101/101. The `422daad` generation kept aside.

**Latest: 2026-10-20 (linux-x64): func-eval's second slice, step 5 built -- writes, and
struct values and strings for made calls.** EVALUATOR.md section 8 question 10 ("Built ... step
5") has the record; difftest/README.md the harness half. **Writes:** `setVariable`/`setExpression`
are the user's own act, so a property's setter (`CallParameterizedFunction`) and a new string
(`NewStringWithLength`) run under `onRequest` and `always`; `never` keeps the old refusals word
for word; a setter that throws refuses the set with what it threw; the response is the
read-back. **NewString for evaluations, decided:** a string the interpretation built is made in
the program with, and only with, the call that takes it (an allocation, not a write; not
interned, so reference identity is the one observable difference). **Structs, measured on
10.0.13:** `CreateValue(VALUETYPE)` is `E_INVALIDARG`, `CreateValueForType` answers a null
reference; a box (`NewParameterizedObjectNoConstructor`, fields written) works for a method with
an IL body and answers garbage from an FCall; a struct in place is passed live (by reference as
`this`). So a struct's `ToString`/proxy/receiver call is offered or made. **The first whole-suite
run found a bug** (the box reaching an FCall, a QCall's struct return read as garbage: the
debuggee died in `nc-evaluate`'s always arm); fixed as a class (`a2060d4`: a box only to a
method with an IL body, struct returns refused on the leaf path too). `cargo test` 302 -> **311**,
warning-free. difftest: eight scenarios moved, classes recorded (string sets, literal-key offers,
struct presentations and proxies offered `expected`; always's answers, throws, two new walls
`gap`); the always arm added to **`collections`, `generics`, `nc-variables`** (sixteen
scenarios), 635 word-for-word rows recorded with no inheritance plus four own classes. Whole
suite on `d5d5206` (05:20Z-05:44Z): **41 of 41 green**. `test_diffing` 202, vscode-smoke
**101/101**. Commits `b925546` (engine), `a2060d4` (the fix), `d5d5206` (difftest, smoke), and
the docs. **Not done:** the user's two decisions above (writing calls, breakpoint conditions), built next; a
user-defined conversion in a set (`op_Implicit`, 11 `nc-variables` rows); a struct a made call
returns; `ceq` of a managed pointer with the interpreter's box (`dictmims`); `DateTime.MaxValue`
still `{System.DateTime}` under `always`, not looked into; the other machines re-dump.

**Latest: 2026-10-20 (linux-x64): step 4 merged (`26ab18d`..`1610e4d`) and
`captures-linux-x64` re-dumped whole on it (the always arm in 13 scenarios): 40 green and
`stepping` caught the await-continuation race in a shape not yet recorded on this box --
netcoredbg/net10.0 dispatched (5/6 frames) against every other arm inline -- 18 rows on its
three pairings, recorded `flaky` under one note; the re-run had every arm inline and was
green; 41 of 41 green from the dump. Checked on the merge first: `cargo test` 302,
warning-free, `test_diffing` all controls, vscode-smoke 97/97.

**Latest: 2026-10-20 (linux-x64): func-eval's second slice, step 4 built -- rendering.**
EVALUATOR.md section 8 question 10 ("Built ... step 4") has the record; difftest/README.md the
harness half. A value's presentation that needs code -- a `ToString()` override, a
`[DebuggerDisplay]` member with a body, a `[DebuggerTypeProxy]`, an exception's `Message` in
`exceptionInfo` -- is **interpreted first**, and a call made only where that refuses
(escalation): `never` byte for byte as before, `onRequest` offers the row by name (lazy; its
expansion makes the call), `always` makes it in the listing's replay. `ToString` = a
user-visible override only (below `Object`/`ValueType`, virtual not newslot, no parameters,
returns string; never an exception's), after `[DebuggerDisplay]`, shown `{text}` as Visual
Studio does (sharpdbg the same rule, no braces; netcoredbg calls none). Proxy: a class with no
collection view ahead of it; made -> public members + `Raw View`; offered -> raw members + a
lazy `Proxy View` row. A writing call shows its refusal by name in the value's place (both
modes). **Past the 64-call budget** every row still waiting is offered by name (70 locked
`ToString`s: 64 made, 6 offered). **Counted first** (`survey_evaluator_gaps.py --rendering`,
new): 39 values shown `{Ns.Type}` where sharpdbg summarises, 58 exception values (left: by
rule), 15 `exceptionInfo` messages. `cargo test` 297 -> **302**, warning-free. difftest: seven
scenarios moved, five classes (offers and `Proxy View` `expected`; `ToString`, display
members, `Message` `gap` on netcoredbg); `func_eval_reach.py` adds the always arm to
**`display`, `members`, `shapes`, `views`** (thirteen scenarios), their 158 rows recorded with
no inheritance; **91 rows newly agree with sharpdbg under `always`, 6 under `onRequest`**.
`test_diffing` 202, vscode-smoke **97/97**. Whole suite on `f37466b` (02:16Z-02:42Z, to a scratch dump): **41 of 41 green**. Commits `26ab18d` (engine),
`f37466b` (difftest, smoke), and the docs. **Not done:** a struct's presentation that needs a
call (no handle holds a struct in place: step 5's `CreateValue`/box); display fragments with
arguments or operators; step 5 (writes); the user's answer on writing calls.

**Latest: 2026-10-20 (linux-x64): step 3 merged (`0805516`..`e3e47f8`) and
`captures-linux-x64` re-dumped whole on it: 41 of 41 green with nothing to triage**, the
always arm in nine scenarios. Checked on the merge first: `cargo test` 297, warning-free,
`test_diffing` all controls, vscode-smoke 92/92. The `b388592` generation kept aside. The writing-call question and the breakpoint-condition
question are the user's.

**Latest: 2026-10-19 (linux-x64), late night: func-eval's second slice, step 3 built -- as
escalation -- with the writing-call refusal and the cross-thread wall.** EVALUATOR.md section 8
question 10 ("Built ... step 3") has the record; difftest/README.md the harness half.
**Counted first** (`survey_evaluator_gaps.py --walls`, extended): the two outright refusals the
design named for step 3 (property via binder/chain walk, the Phase 1 indexer) answer **0**
rows; the walls a leaf call cannot be made past answer 404 (always arm: `AsPointer` 287, the
lock 28, stores 69, the `MethodTable*` read 10, ...) and 357 (default arm). **The rule:** `cil`
offers every frame a refusal passes through, innermost first; the engine takes the first whose
receiver and arguments are all program values (not an object, string -- literals included --,
struct copy, lambda, handle or pointer the interpreter made; not `Monitor`/`Lock`; not a byref
or struct return; a class `newobj` as `NewParameterizedObject`), records it at the ordinal the
run had reached, and the replay answers it at entry (the calls made inside it dropped; memo,
ordinal check, handles unchanged). Where none can be made the refusal says why the outermost
could not. **A call the interpreter proved writes** (it reached the store: `Exception.Data`,
`TargetSite`/`Source`, `Delegate.Method`, `Dictionary.Keys`) **is refused by name under
`always` and `onRequest` -- awaiting the user's answer** whether `always` may make one.
**Cross-thread:** `Debugger.NotifyOfCrossThreadDependency` refused where interpreted
(`Task.Result` on a pending task, 28 ms), and a made call that raises it aborted on the custom
notification: **0.54 s vs 11.0 s** without it (timeout, both aborts refused, the thread left
elsewhere). Also: a string's length from the runtime (U+0000), `FastAllocateString` refused at
the leaf, the call budget 16 -> 64 (an exception's listing needs 28). **Now answering:**
`$exception.StackTrace`/`SerializationStackTraceString`/`Message`, `nums.Contains(9)`,
`AgePer(0)` (the catching call), `WordCount(...)`, lookups that throw `KeyNotFoundException`;
**258 rows agree with both oracles under `always`**. `cargo test` 283 -> **297**. difftest:
eleven scenarios moved, recorded class by class (offers `expected`, a listing's later rows too; writing calls, annotated
refusals, throws' transport, the Type-identity wall, the void operand `gap`; lambdas answered
`gap` on netcoredbg); `func_eval_reach.py` adds the always arm to **`nc-extensionmethods`**
(nine scenarios now). Whole suite on `7138a58` (00:25Z-00:50Z, to a scratch dump): **41 of 41 green**. `test_diffing` 202, vscode-smoke **92/92**. Commits `0805516`
(engine), `eafaba2` (budget), `bbabaa4` (difftest), `635dee5` (a listing's later rows offered),
`7138a58` (their triage), and the docs. **Not done:** the user's
answer on writing calls; Type identity between a program `Type` and the interpreter's (9
`linq` rows); typing a void operand before making it; steps 4-5; the other machines re-dump.

**Latest: 2026-10-19 (linux-x64): second slice steps 1-2 merged (`bdfe03c`, `cef9494`,
`d04430b`; a stray trace log the engine commit carried, `hexdbg/crates/engine/1`, dropped in
the merge) and `captures-linux-x64` re-dumped whole on it: 41 of 41 green with nothing to
triage**, the always arm now in eight scenarios (`graphs`, `linq` added). Checked on the merge
first: `cargo test` 283, warning-free, `test_diffing` all controls, vscode-smoke 90/90. The
`2d3fe3a` generation kept aside.

**Latest: 2026-10-19 (linux-x64), night: func-eval's second slice, steps 1 and 2 built --
the replay, JIT placeholders, and calls with no IL body.** EVALUATOR.md section 8 question 10
("Built 2026-10-19") has the record and **what it changes for steps 3-5**; difftest/README.md
the harness half. **The mechanism, as designed:** the n-th call an evaluation cannot make is
recorded (receiver and arguments as strong handles or primitive bytes, objects a pointer
argument points into pinned), made with `CallParameterizedFunction`, kept in a per-request
memo by ordinal, and the evaluation replayed; a replay whose n-th call is not the memo's is
refused naming both (measured live: `Calls.Mismatch`, a `memset` that changes what the replay
reads). One call per round, 16 a request; an initializer run forgets the memo. Setting as the
first slice: `never` byte for byte, `onRequest` a lazy node naming the call (and the parts of
a value the user asked for are the same request), `always` made; conditions/logpoints and
rendering never make one. **Counted first** (`survey_evaluator_gaps.py --walls`, new): default
arm 310 placeholder rows, 89 no-IL-body; **297 of the 310 have a managed pointer in or out**
(`Unsafe.AsPointer` 286) and are refused by name -- the design's "make the placeholder itself"
holds only for `IsBitwiseEquatable`, `IsReferenceOrContainsReferences`, `GetMethodTable`.
`Monitor.TryEnter_FastPath` is refused by name (a lock made alone stays held). Now answering:
`System.Array.IndexOf(words, words[1])` 1, `slist[str[k]]` (CompareString, strings pinned;
**48 rows agree with all three oracle arms** under `always`). **The lesson for step 3:** the
leaf is usually the wrong call -- make the nearest enclosing frame whose arguments are program
values (escalation). `cargo test` 270 -> **283** (cil +5, funceval unit +1,
`tests/funceval_calls.rs` +7). difftest: ten scenarios moved, classes recorded (offers
`expected`; refused-by-name, lock, `Data`'s store, `MyInt` `gap`; `TestTimeOut` `expected`);
`func_eval_reach.py` puts the always arm in **`graphs` and `linq`** too (eight scenarios), their
rows recorded with no inheritance. Whole suite on the triaged commit (`cef9494`, 21:10Z-21:36Z, to a scratch dump): **41 of
41 green** (`stepping`'s race did not show this time).
`test_diffing` 202, vscode-smoke **90/90** (a call offered and made through VS Code). Commits
`bdfe03c` (engine), `cef9494` (difftest), and the docs. **Not done:** steps 3-5, the
cross-thread-dependency notification, the user's question on conditions; the other machines
get the new rows (and the graphs/linq always arm) when they re-dump.

**Latest: 2026-10-19 (linux-x64): `captures-linux-x64` re-dumped whole on `87909d7` (the
three always-arm bugs fixed), 19:41Z-20:07Z: 41 of 41 green with nothing to triage**, both
hexdbg arms where they run (211 files). Checked on the merge first: `cargo test` 270,
warning-free, `test_diffing` all controls. The `e82d0f8` generation kept aside as
`captures-linux-x64-2026-10-19-e82d0f8.zip` / `-dir`.

**Latest: 2026-10-19 (linux-x64), evening: the always arm's three suspected engine bugs
were engine bugs, all fixed, each as its class.** EVALUATOR.md section 8 question 3 ("Three
bugs the always arm found") has the record; difftest/README.md the harness half.
(1) `decimal.One`: a struct-typed static arrives as a reference to its box
(`rsclass.cpp`, `fIsBoxed`) and `reads_as_default` judged the reference, so no doubt was
noted. Fixed, and the class: under `onRequest` a value *computed from* a static in the doubt
is now offered at any depth (binder, through `this`, inside an interpreted body, a property
getter), and a refusal grown by the root's doubt is offered like a refused static; a
default read counts only in a type with no non-default static
(`funceval::initialised_by_evidence`). `[DecimalConstant]` as a constant was considered and
not done: it would have fixed one field. (2) `dictsi[str[2]]`: not `str` being null --
`conv.u8`/`conv.u`/`conv.r.un` sign-extended an int32, so `HashHelpers.FastMod` misplaced
every key whose hash has bit 31 set ("two", "five", "six"). (3) `str[2 + 2]`: the binder
rebuilt the program's string as its own text; a live argument stays live now. `cargo test`
265 -> **270** (cil `widening_an_int32_follows_the_targets_sign`, `tests/funceval_found.rs`
x4, all failing before). difftest: the six, then the whole suite (19:10Z-19:37Z): **40 of 41
green**, `stepping` the recorded race, green on its re-run; **61 rows now agree with all
three oracle arms under `always`** (nc-evaluate 1, nc-evalarraysindexers 60); three classes
recorded (doubt offered at any depth, 12, expected; refusal grown by the doubt offered, 76,
expected; `slist[str[2 + 2]]` at `CompareString`, 8, gap). The old always-arm gap entries for
these rows are stale, left for the prune. `test_diffing` 202, vscode-smoke **88/88**.

**Latest: 2026-10-19 (linux-x64), later still: item 2(a) done -- `hexdbg-always/net10.0`, hexdbg
in `funcEval: always` as an arm of its own, in the six scenarios the mode reaches, triaged;
three suspected engine bugs found.** difftest/README.md has the section ("hexdbg in
`funcEval: always`, an arm of its own").

**The harness.** A hexdbg arm whose resolved mode is not the default is named
`hexdbg-<mode>/<framework>` (`adapters.arm_name`), so its dump file, pairing and adjudications
are its own; the default arm keeps its name and its captures (23 of 24 byte-identical to
`captures-linux-x64` in the six, the 24th only in the `_methodPtr` pointers every run moves).
**No inheritance between arms**: a draft let the always arm inherit the onRequest arm's
gap/flaky verdicts for word-for-word rows; dropped, because it would judge unseen exactly the
row the arm exists to find (one `always` should have moved and did not -- `decimal.One` is
one). `_meta.json` records each arm's mode. An archive without the arm: `crossdiff` names it
per scenario and in a summary and compares the rest; `--from-dump` names it and exits
`unavailable`; `stale` lists its entries as not judged. `tools/func_eval_reach.py` says where
a mode reaches. `test_diffing` 177 -> **202**.

**Where and what.** `comparer`, `usings`, `nc-evaluate`, `nc-evalarraysindexers`,
`nc-exceptionbreakpoint`, `nc-nojmcexceptionbreakpoint` (the reach tool over all 41; `graphs`,
`stepping`, `threads` showed rows that a re-run proved are races). **122 rows the onRequest arm
diverges on agree under `always`** (117 with both oracles; comparer 8, nc-evaluate 68,
nc-evalarraysindexers 46), and usings' `TimeSpan.MaxValue.Ticks` gives sharpdbg's value: the
first slice's measured value. 3,049 entries, 104 notes: word-for-word rows re-recorded class
by class with why the slice cannot reach each class; moved rows as their own classes
(`Monitor.TryEnter_FastPath`, `TryGetHashCode`, `CompareString` -- second-slice calls, gap on
hexdbg; CS0176/CS1503/`Target` now reached, gap on netcoredbg; `cl.cl`'s value, expected).

**Suspected engine bugs, recorded as gaps on hexdbg, not fixed (no `crates` change here;
all three fixed since, the entry above):**
(1) `decimal.One` is never initialised -- `mcTest3.Calc1(1.0M)` 1.0 in both modes, oracles
2.0; `decimal.One` reads 0 under `always`, is not offered under `onRequest`, `System.Decimal`
does declare a `.cctor` (reflection), and `HEXDBG_TRACE` shows no func-eval: the struct-typed
static's default is not noted (`values::note_static_read` / `reads_as_default`) or is dropped
before `run_initializers`. (2) A string-keyed lookup of a present key answers a throw:
`dictsi[str[2]]` "threw IndexOutOfRangeException", `indexAsString[2|5|6, str[k]]` reach
KeyNotFoundException, while keys 0, 1, 3, 4 agree with both oracles at the same stop (an
interpreter bug the mode exposed: `str` is null until Program's initializer runs). (3)
`dictsi[str[2 + 2]]` is refused as "a string this evaluation built" although `str[4]` is the
program's string and `dictsi[str[4]]` answers 4. Whole suite with the arm, on the commit (18:08Z-18:34Z, 26 min, to a scratch dump): **40 of 41
green**, `stepping` the recorded await-continuation race (netcoredbg/net10.0 dispatched, 5
frames; 6 rows on each pairing), green on its re-run. Not done: the other three machines get
the arm when they re-dump (until then crossdiff says it is one-sided); vscode-smoke not run (no
DAP-surface change).

**Latest: 2026-10-19 (linux-x64): both of the day's branches merged (`landing_evaluate`,
func-eval's first slice) and `captures-linux-x64` re-dumped whole on the merged engine
(`ed3e406`, 16:54Z-17:20Z): 41 of 41 green with nothing to triage**, hexdbg's arm recorded
as `onRequest` in every `_meta.json`. Checked on the merge before the run: `cargo test`
265, `test_diffing` all controls, vscode-smoke 88/88. Packed (205 files); the `108bec5`
generation kept aside as `captures-linux-x64-2026-10-19-108bec5.zip` / `-dir`.

**Latest: 2026-10-19 (cloud container, linux-x64), later: func-eval's first slice built --
the setting, the eval primitive, and a static whose type initializer has not run as its first
consumer.** EVALUATOR.md section 8 question 3 has the whole record ("Built 2026-10-19") and
question 10 the design of the next slice (getters and calls: replay, not re-entry).

**What exists.** `funcEval` = `never` / `onRequest` (default) / `always` and
`funcEvalTimeoutMs` (default 5000) in a launch/attach configuration, over the per-user file
(`$HEXDBG_SETTINGS`, `%APPDATA%\hexdbg\settings.json`, `$XDG_CONFIG_HOME` or
`~/.config/hexdbg/settings.json`, macOS included), over the default; a bad value fails the
launch; `Request::FuncEvalSettings` reports it with sources (`settings.rs`).
`Controller::func_eval` (`session.rs`): eval on the frame's thread, other threads frozen,
events pumped on the controller thread, stops inside the evaluated code skipped, frames
re-walked after; at the timeout `Abort`, then `RudeAbort`, then give up stopped. Static reads
note the type an initializer could answer (`funceval.rs`); `always` runs it
(`NewParameterizedObjectNoConstructor` + `GC.SuppressFinalize`, the oracles' way) and asks
again; `onRequest` offers a DAP lazy node (refused static, default-reading doubt, property row
whose getter reached one) that an expansion or a `repl` evaluate runs; `never` is the old
engine. **Measured:** other threads run during an eval unless frozen (1 -> 1 ticks frozen,
2 -> 269 not); a gentle abort does not end a `.cctor`, `RudeAbort` does (4.0 s with a 1 s
timeout); `GetResult` of an aborted eval is `0x131319`; `IntPtr.Zero` reads 0 once `IntPtr`'s
class init has run. `cargo test` **265** (the base's `usings` test failed on this box before
the change: Linux's `CLASS_NOT_LOADED` sentence; fixed). vscode-smoke **88/88** (a fifth
session drives the lazy node through VS Code). difftest on this box: 34 of 41 green as they
were, 110 rows in four classes recorded (lazy offers `expected` under `onRequest`, usings'
`TimeSpan` a `gap` on netcoredbg), then the whole suite on the commit: **40 of 41 green** (`asynciter` green on a re-run after an oracle timeout under load); `nc-nojmcasyncstepping`'s 54
netcoredbg-vs-sharpdbg rows are unrelated to hexdbg and recorded by this platform's own pass
(the entry below). The harness
sends the arm's mode explicitly and records it in `_meta.json`; no `always` arm yet.

**Latest: 2026-10-19 (linux-x64): the first whole-suite run on a fourth platform,
`captures-linux-x64`, 41 of 41 green.** Dumped on `108bec5`'s engine before the
`landing_evaluate` merge (so its `stepping` has no landing rows yet), 14:2xZ-15:2xZ, CoreLib
10.0.13, 9.0.21 for the net9.0 arm. 39 green first time, two classes, each re-run before
judging. **`stepping`, 6 rows, `flaky`:** the await-continuation race on the hexdbg pairing,
netcoredbg inline (12 frames, 13 at the step; arm64 has 13/14) against hexdbg dispatched
(6/7); the re-run had both inline and was green. **`nc-nojmcasyncstepping`, 54 rows, `gap` on
sharpdbg:** the recorded class (no `[DebuggerStepThrough]` / `[DebuggerNonUserCode]` with
just-my-code off) in this platform's shape, its first stepIn landing on the attributed
method's own brace (`Program.cs:54`) rather than in `Object..ctor()` (win) or
`AsyncTaskMethodBuilder.Create()` (osx, linux-arm64); four runs, the same 54 rows. The
whole-suite run's own capture of that scenario timed out at step 1 on the sharpdbg arm
(30 s, while an agent's `cargo build` shared the four cores) and was replaced in the
archive by the fourth re-run; the timeout is not recorded. Packed as
`captures-linux-x64.zip` (205 files). `stepping` re-dumped after the merge, green, so this
archive carries the landing rows (hexdbg 5 and 10, 8, 8, 12). The SessionStart hook
(`.claude/hooks/session-start.sh`) checked from a fresh clone: 1 min 25 s with .NET already
present, then `basics` green. **Not done:** crossdiff of linux-x64 against the other three
(wait for their re-dumps on one engine, item 1).

**Latest: 2026-10-19 (linux-x64, harness): item 3 below done -- a step landing evaluates
`landing_evaluate`, so `$returnValue` reaches the archive.** A breakpoint's (or the
scenario's) `landing_evaluate` list is asked in the top frame of every landing of its step
script and recorded as the landing's `evaluate`, in the breakpoint stop's shape. Opt-in, not
the breakpoint's `evaluate` reused (a step in lands where those locals do not exist), so a
scenario that does not ask is byte-identical: `basics`, `nc-stepping`, `nc-asyncstepping`
dumped before and after, 12 of 12 arm captures identical (one sharpdbg capture needed a
second run past the async-void race). `stepping.json` opts its four breakpoints in:
**hexdbg captures 5 (and `$returnValue * 2` 10), 8, 8, 12 at the step-out landings** and
"does not exist" at every other landing. 67 new rows, three `gap` classes (neither oracle
at any landing; hexdbg's refusal before the step out; hexdbg's values after it), green live
and from the dump. `test_diffing` 166 -> **177**. The other archives lack these rows until
each machine re-dumps (crossdiff skew until then; item 1 now moves them too).

**Latest: 2026-10-19 (cloud container, linux-x64): the three 10-04 zips received, the
func-eval question decided, and this box set up as a fourth machine.** The zips (205 files
each) are unpacked in `difftest/`: Windows is from the `b96ffef` engine (15:02Z), both Unix
archives from the morning's (11:14Z, 11:32Z), so they lack the `$returnValue` rows and item
1 below still stands. Offline on them: win-vs-osx and win-vs-linux differ only by those 5
`stepping` rows per arm (skew, not platform); osx-vs-linux, never crossed on this
generation, shows 40 untriaged rows in known classes (Mac `E_FAIL` vs Linux
`CLASS_NOT_LOADED` in `usings`, the sharpdbg await-continuation race in `stepping`, two
`nc-evaluate` rows re-worded by `8da90f7`), to triage after the Mac re-dump rather than
before; `difftest.stale` over the three: 0. **The container** (Ubuntu 24.04 x86_64, open
network) took the .NET 10 SDK (10.0.402, runtime 10.0.13) and the .NET 9 runtime (9.0.21),
netcoredbg 3.2.0-1092 by its release URL (the GitHub API is blocked here, so
`get_netcoredbg.py` cannot list releases; the download itself works), sharpdbg at the pin,
and the runtime source at 10.0.13. `cargo build --release` clean; `basics` green with all
four arms; **vscode-smoke 76/76 headless under `xvfb-run`**. None of it persists past the
container: a setup script would.

**Latest: 2026-10-04 (Windows): the Windows half of the day's steps done -- re-dump, the
platform axis on three archives, the prune (24) -- then two features: C#'s double and float
layout, and `$returnValue` on step-out (with `$exception` in `evaluate` for free).**

**The chores (commit `253ac52`).** Both Unix zips verified by content (205 files each, taken
11:14Z-11:47Z) and unpacked, the old directories kept aside as `captures-osx-arm64-2026-09-28-dir`
and `captures-linux-arm64-2026-09-25-dir`, the 09-30 Windows generation as
`captures-win-x64-2026-09-30.zip` / `-dir`. `captures-win-x64` re-dumped whole on the committed
engine (41 scenarios, 40 minutes): 38 green, four new rows in three scenarios, each its own
class. **Two of the box's predictions held and one did not.** `comparer` at `before`: the
comparer *is* pre-initialised on Windows (item 16b), so `dict[2]`, `dict[4]` and both
`ContainsKey` rows answer and agree with the oracles, and `dict[7]` stops at `System.SR` as it
does at `after` everywhere (gap, hexdbg pairing). `usings`: the `DateTime` summary is this box's
culture with an ordinary space before `PM` where the Mac's ICU writes U+202F (sharpdbg pairing),
and **`TimeSpan.MaxValue.Ticks` refuses with `CORDBG_E_STATIC_VAR_NOT_AVAILABLE`, not the
predicted `CLASS_NOT_LOADED`**: on Windows the type is loaded before the program touches it
(CoreLib's R2R image) but its statics have no storage, so the optional question is answered --
pre-loaded, not pre-initialised -- and the three platforms give three HRESULTs for one refusal.
`asynciter`: sharpdbg's synthetic async-caller frame absent once (7 frames, flaky). Then
win-vs-osx and win-vs-linux `crossdiff`: 23 and 56 rows, five and five classes -- the same
three above, the two `nc-evaluate` nested-static rows re-opened by `8da90f7`'s rewording, and
the async continuation race on the sharpdbg arm in `stepping` (Windows took the inline branch,
Linux the dispatched one, 36 rows, flaky). Both axes green. `difftest.stale` over the three
archives on one engine: **24 stale** (14 `linq`, 6 `stepping`, 4 `nc-evaluate`), pruned; all
three archives re-diffed green from their dumps (41/41 each).

**Then the double rendering, found on the Mac and fixed here.** `values::float_text` now lays
the shortest round-trip digits out as CoreLib's `Number.FormatGeneral` does: scientific when
the point would sit past `max(digits, 17)` places for a double (9 for a float) or more than
three zeros after it, exponent signed and two digits wide. `double.MaxValue` is
`1.7976931348623157E+308`, `4.9E-324` is `5E-324`, `1e16` stays positional and `1e17` is
`1E+17`; measured against the runtime itself (a `dotnet run` probe of 42 values) and against
Roslyn's text for every float and double constant in the primitives corpus, whose test
compared floats numerically until now and compares them as text since (`tests/primitives.rs`:
that is the test that failed before and passes after). Nine unit cases in `values.rs`.

**Then `$returnValue`**, the first of the 09-30 proposals and the one EVALUATOR.md section 8
question 7 had answered "its own item". Smaller than predicted: a `StepComplete` with
`STEP_RETURN` is already stopped at the call's return address, the one native offset the
runtime will read the return register at, so `session::return_value_after_step_out` only has
to say which call -- and the runtime decides that itself, refusing every call whose return
address is not the current one. The caller's IL is decoded, every `call`/`callvirt` tried
nearest the IP first, the first the runtime confirms is the value. `void` and struct returns
are the runtime's own refusal and show nothing. The value rides in `FrameInfo::pseudo` with
`$exception`, and `frames::locals` lists both ahead of the program's locals, so the tree,
the scope's count and an expression see one list: `$returnValue * 2`, `$returnValue.ToString()`
and `$exception.Message` all evaluate now; `setVariable` on a `$` name is refused.
`tests/stepping.rs` steps out of `Add(2, 3)`, `box.Value`, `Local(4)` and `twice(6)` and
asserts 5, 8, 8, 12 from the source -- neither oracle reports return values, so the harness
can only record the rows as a gap on the oracles; `stepping.json` carries `$returnValue` rows
on those four breakpoints. `cargo test` **250**. vscode-smoke **76/76**.

**Measured, on the new engine:** the whole suite re-dumped into `captures-win-x64` (41 scenarios, 15:02Z-15:25Z); **40 green, `stepping` re-opened only its new evaluate rows** -- 20, two classes: netcoredbg cannot lex `$` at all (`CS1056`), sharpdbg reports the unknown name as a successful evaluation (its error transport), both `gap`. **A harness limit found on the way:** `capture.py` evaluates at breakpoint stops only, never at a step landing, so the rows that would show hexdbg's 5, 8, 8, 12 after the step out are not captured; the scenario rows measure the refusal before the step, and the engine test is where the values are checked. Evaluating the breakpoint's list at each step landing too would put them on the harness (item 3 below). 41/41 green from the dump, zip re-packed (205 files); no recorded row moved for the double layout, since no corpus value crosses its thresholds.

**Next**, in order:

1. **Mac, on pull**: `cargo build --release`, `cargo test` (265), re-dump whole (the `stepping`
   rows and Locals move: `$returnValue` after each step out), crossdiff osx-vs-win from the
   Windows zip the user carries (`captures-win-x64.zip`, re-packed from the new engine), then
   Linux by `--docker`, then `difftest.stale` over the three.
2. **Func-eval: the first slice is built (2026-10-19, above); next, in order:** ~~(a) a hexdbg
   arm in `funcEval: always` (its own arm name, so its adjudications are its own) to diff the
   answers against the oracles~~ **done 2026-10-19** as `hexdbg-always/net10.0` in six
   scenarios (the top entry); ~~its three suspected engine bugs go first~~ **done
   2026-10-19 evening** (`decimal.One`, the `conv.u8` widening, the binder's string copy;
   the top entry), then (b) the second slice, getters and calls, as EVALUATOR.md
   section 8 question 10 designs it (JIT placeholders first) -- **steps 1 and 2 done
   2026-10-19 night**; ~~step 3 as *escalation*~~ **done 2026-10-19 late night** (the top
   entry: the nearest enclosing call whose arguments are program values, which covered the
   lock and the pointer placeholders); **waiting on the user**: whether `always` may make a
   call the interpreter has proved writes (`Exception.Data`, `TargetSite`/`Source`,
   `Delegate.Method`, `Dictionary.Keys` -- refused by name until then; since step 4 a
   `ToString` that writes shows the refusal in the value column too); ~~step 4
   (rendering)~~ **done 2026-10-20** (the top entry: `ToString` overrides, display members,
   type proxies, `exceptionInfo`'s `Message`; the always arm now in thirteen scenarios);
   ~~step 5 (writes)~~ **done 2026-10-20** (the top entry: setters and new strings for a set,
   strings and struct values for made calls; the always arm in sixteen scenarios); next the
   Type-identity hook and typing a void operand, a user-defined conversion in a set, a struct a
   made call returns; and (c) the
   user's question whether a breakpoint condition is a request. On the Mac and Windows: re-dump, expect the
   same four classes (the entries name no HRESULT), then prune the old refusal entries with
   `difftest.stale` over all three archives.
3. ~~**Harness: evaluate at step landings**~~ **done 2026-10-19** as an opt-in
   `landing_evaluate` (see the top entry); only `stepping` opts in. Then, still not chosen: `$returnValue` on a step *over* a call (vsdbg's Autos behaviour; needs the
   live-offset breakpoint the step-out did not), the `EnumerateChains` mid-continue bug (item 5
   of 09-25), trace-collect (§5.3), set next statement (`gotoTargets` is refused today), the §4A
   rows (`modules`/`loadedSources`, `source`, exception options, `completions`,
   `stepInTargets`), hex formatting, the two §8 questions.
4. Housekeeping: ~~the six dead-code warnings `cargo build` prints and the `phase1_chain`
   visibility lint~~ **done 2026-10-19** (`cargo build` and `--release` warning-free; the two
   `Attached` fields that own the ICorDebug and the callback kept with a field-level allow); the stale *rules*
   `difftest.stale` lists for a person (the `*.namedVariables` rule under eleven ported
   scenarios, asynciter's `*.children[*:Item]*`, shapes' one) -- read before deleting, a rule
   that matches nothing is either dead or a typo. Splitting this file (proposed, deferred by the
   user on 2026-10-04).

**A note on method.** Engine sources were edited while the first re-dump ran, so the adapter's
"binary OLDER than sources" warning fired from `nc-asyncstepping` on; the binary itself was
the one built from `465b3a6` at the session's start and was not rebuilt until the run ended,
so the archive is that engine's. Do not repeat it: edit after the run, or dump to a scratch
directory.

**Earlier: 2026-10-04 (Mac): item 16 answered for both Unix boxes by a new `comparer`
scenario, both Unix archives re-dumped on one engine, the osx-vs-linux axis green; then
static calls and reads on `string`/`object`/`System.*` types (item 3 of the 09-28 list),
types through the file's `using` directives, aliases and `using static`; and the user's
Visual Studio measurement for section 8 question 3.**

**Then item 3 of the 09-28 list, built the same morning: static members through a type the
frame's module does not declare.** A predefined keyword is the binder's `Root::Keyword` and
names its framework type; a dotted name the frame's module does not resolve is read as fully
qualified in any loaded module (`binder::through_type`, `qualified_type_prefix`); a `const`
field answers from its metadata Constant row (`literal_of_type`); a `null` literal reaches a
`string` parameter (it was refused at the call site after overload resolution accepted it).
Answers now, each sharpdbg's answer: `string.IsNullOrEmpty(youngest.Name)` false,
`string.IsNullOrEmpty(null)` true, `object.ReferenceEquals(youngest, people[1])` true, the
qualified identity row `people.FindIndex(p => object.ReferenceEquals(p, youngest))` 1,
`System.Math.Max(youngest.Age, 30)` 30, `string.Concat("a", "b")` "ab", `string.Empty` "",
`int.MaxValue`. `System.Array.IndexOf(words, words[1])` binds and stops at
`RuntimeHelpers.IsBitwiseEquatable`, a JIT placeholder (`gap`; sharpdbg answers 1). Nine rows
on `linq.json` (no corpus line moved), 60 divergences in eight classes, green; the whole
suite re-run on the Mac to a scratch dump, 40 green. `cargo test` **246**. **And then the
`using` directives** (same day): `ppdb` reads the ImportScope table (`PortablePdb::imports`,
innermost scope first; a method Roslyn gave a nil import scope -- `Person.Name`'s getter on
`corpus/Linq` -- borrows its file's), and `eval::type_prefix` tries the first segment under
each imported namespace between the frame's module and a fully qualified name, CS0104 on
two hits in one scope. `Math.Max(youngest.Age, 30)` 30, `String.IsNullOrEmpty` false,
`Math.PI` (a `const`, now read in the Phase 1 walk too), `String.Empty`, the identity row
through `Object.ReferenceEquals`, all sharpdbg's answers; five more `linq` rows, 39
divergences in seven classes. `cargo test` **247**. **Then aliases and `using static`**,
on a new `corpus/Usings` / `scenarios/usings.json` (no existing corpus line moved): `PI`,
`E`, `Max(3, 7)`, `Abs(-4)` by simple name, `M.Max` (type alias), `Sys.Math.Max` (namespace
alias), `Inner.Abs` (an alias in the namespace declaration's own import scope), all
sharpdbg's answers; `Thing.Value` with two imported namespaces supplying `Thing` refused as
CS0104 (sharpdbg says the same over its error transport). 97 divergences, sixteen classes,
green. `cargo test` **248**.

**And a measurement by the user that changes how section 8 question 3 reads**: Visual
Studio 2022 on .NET 9 *runs* a type's initializer when a static of it is watched (a
`Probe` type with an explicit static constructor and a printing initializer; the watch
printed). So hexdbg is the only debugger of the four that refuses `TimeSpan.MaxValue` in a
program that never touched `TimeSpan`. Recorded in EVALUATOR.md section 8 question 3; the
rule stands until the user decides the func-eval question (refuse / simulate the
initializer privately / run it, perhaps only on request). The refusal itself now says what
was asked and which static failed; two `nc-evaluate` message rows re-recorded for it.
**Found, not fixed:** a computed `double` renders with Rust's `{}`, so `double.MaxValue`
and the literal `4.9E-324` print hundreds of digits where C# writes `1.7976931348623157E+308`
and `5E-324` (`values::float_text`). **The archives**: both Unix boxes re-dumped whole on
`8da90f7` the same afternoon (Mac 41/41 green; Linux by `--docker`, four Linux shapes
recorded in `0519341`: the await-continuation race on the sharpdbg pairing, the container's
invariant-culture `DateTime` summary, and the two static-read refusals with Linux's
`CORDBG_E_CLASS_NOT_LOADED`), packed at 205 files each; the morning's zips kept as
`captures-*-2026-10-04-3ec22f1.zip`. Windows is the one left; see the box at the top.

**Item 16's practical question, answered: once the program has used
`EqualityComparer<int>.Default` itself, hexdbg evaluates a `Dictionary<int,…>` indexer on
the Mac and on Linux.** `corpus/Comparer` (`349145f`) reads one dictionary at two stops:
`before`, where only `Add` has run, and `after`, where an out-of-line helper has read the
comparer. At `before` every lookup refuses at the comparer static, with each platform's
HRESULT (Mac bare `E_FAIL`, Linux `CORDBG_E_CLASS_NOT_LOADED`, as `dictis` records); at
`after`, `dict[2]`, `dict[4]` and both `ContainsKey` rows answer and agree with both oracles
on both boxes. `dict[7]` still stops at `System.SR` (the `dictis[i7]` class). **The helper
must stay out of line**: with `EqualityComparer<int>.Default` written in `Main` the JIT loads
the type when it compiles `Main`, and `before` read `CORDBG_E_STATIC_VAR_NOT_AVAILABLE` (loaded,
uninitialised) instead of the ported test's never-loaded state -- measured, then moved. What
initialises the comparer on Windows before the stop (16b) is still not measured; it no
longer decides what a Unix user gets.

**Measured.** No engine change (`cargo build --release` current). `captures-osx-arm64`
re-dumped whole (02:40Z–02:57Z): **40 of 40 green**, 160 arms ok. `captures-linux-arm64`
by `--docker` from `349145f` (03:02Z–03:18Z; image cached, the whole job 30 minutes, not
the hour-plus the memory warned of): 39 green and `comparer` re-opened its 6 refusal
messages for Linux's HRESULT, recorded as Linux entries; **40 of 40 green from the dump**.
osx-vs-linux `crossdiff`: **only those 6 rows** (Mac `E_FAIL` vs Linux `CLASS_NOT_LOADED`),
recorded `expected` beside the `dictis` class; green. The 09-28 `linq` skew and thread race
are gone from this pairing. Both zips re-packed (200 files each = 40 x 5); the previous ones
kept as `captures-osx-arm64-2026-09-28-55baee1.zip` and
`captures-linux-arm64-2026-09-25-ea71a5b.zip`.

**Not done: the three-platform prune.** The Windows archive here is still 09-25's, so
`difftest.stale` would read old refusals as live. **Windows, on pull:** `cargo build
--release`, re-dump whole (or at least `comparer`; Windows probably answers at `before`
too, which is a divergence on the hexdbg arm against neither oracle and a new platform row
against both Unix boxes), crossdiff win-vs-osx and win-vs-linux, then carry
`captures-win-x64.zip` here (or both Unix zips there) and prune the 33 with all three on
one engine.

**Next**, in order: the Windows step above and the prune (re-dump `linq` everywhere first);
then features. **The func-eval question for the user** (above; it decides static
initializers, property getters and calls the interpreter cannot do). Still not chosen: the
`double` rendering above, `$returnValue` on step-out, the `EnumerateChains` mid-continue
bug (item 5), trace-collect, set next statement, the §4A rows, and the two §8 questions.
Also proposed: splitting this file (a short resume page, a dated journal, a findings file,
per-machine setup) -- deferred by the user on 2026-10-04.

**Earlier: 2026-09-30 (Windows): item 1 of the 09-28 list done, item 16b measured, and
vscode-smoke's first Windows run of sessions 3 and 4 found an adapter bug, fixed.**

**Done.** The Mac's `captures-osx-arm64.zip` verified by content (39 directories, every
`taken` 2026-09-28 17:15Z–17:32Z); the 09-09 directory moved aside as
`captures-osx-arm64-2026-09-09-dir`. `cargo build --release`, `cargo test` **244**.
`captures-win-x64` re-dumped whole: **39 of 39 green with nothing to triage**, `gates` green
on its first Windows run and `linq` moved exactly as predicted. win-vs-osx `crossdiff`
**green**, the `linq` skew gone; `difftest.stale` over the three: 33 stale entries (14
`linq`, 19 `nc-evalarraysindexers`), **not pruned** — Linux is still on `ea71a5b`, so the
prune waits for its re-dump (item 2 below). The previous Windows zip kept as
`captures-win-x64-2026-09-25-8cae26f.zip`.

**vscode-smoke on Windows: 75/76, then 76/76 after a fix.** The failing check was the
logpoint's `source`: right file, right line, `F:\...` against VS Code's `f:\...`. The PDB
records whatever drive-letter case the build ran under (the smoke debuggee built from `F:`,
`corpus/Linq` from the extension host's `f:`), and the adapter reported the PDB's spelling.
Its `sources` map, documented as spelling a frame's path "the way the client knows it", was
declared and **never filled**, so the top-frame check had been passing by the accident of
which shell built `Linq`. Now `setBreakpoints` records each *absolute* client path under
`path_key` (case- and separator-insensitive on Windows, exact elsewhere) and `stackTrace` and
the logpoint `output` event answer in the client's spelling. `breakpoint` events and the
`setBreakpoints` response keep the PDB's name, deliberately: that is the resolve answer
`nc-srcbreakpointresolve` records, and a relative spelling never replaces it. Suite re-run on
the fix: 39 green; the archive above is re-packed from that run.

**Item 16b, measured, and the hypothesis did not survive it.** `nc-evalarraysindexers` with
every debuggee under `DOTNET_ReadyToRun=0` (scratch dump, not recorded): **Windows still
answers all 17 present-key `dictis[...]` spellings** ("one", "four", "three"). The setting
reached the debuggee — `dictis[5]`'s refusal moved from `System.SR`'s
`CORDBG_E_CLASS_NOT_LOADED` to `CORDBG_E_STATIC_VAR_NOT_AVAILABLE`, the same move the Mac
showed. So with the same all-JIT code, `EqualityComparer<int>.Default` is initialised at this
stop on Windows and not on the Mac: **the difference is not what each platform's CoreLib R2R
image contains**; something on the Windows side runs `get_Default` before the stop and
nothing on macOS does. What, is not measured. The practical question is still the corpus row
item 16 names — read `EqualityComparer<int>.Default` before the stop and see whether both Unix
boxes then answer — which decides whether a Unix user gets a dictionary indexer once the
program has touched the comparer itself.

**Next**, in order: the 09-28 list below from item 2 (Linux re-dump, then the three-platform
prune of the 33), with the `EqualityComparer<int>.Default` corpus row added before it so
the Linux run measures it too; then features. Proposed on 09-30, not yet chosen by the user:
`$returnValue` on step-out (`ICorDebugILFrame3::GetReturnValueForILOffset`, already in
`bindings.rs`), static calls on a keyword type (item 3), trace-collect (§5.3; logpoints, hit
counts and the evaluator are its parts), set next statement (`gotoTargets` is refused today),
and the func-eval fallback as a §8 question.

**Earlier: 2026-09-28 (Mac): items 1, 2, 3, 5 and 6 of the 09-25 list done, and a lost-stop
bug found by item 6 and fixed.** The harness sends `hitCondition` and `logMessage` (`gates`);
a lambda parameter inside a call or index argument evaluates, nested lambdas included;
`String._firstChar` is answered (question 9, taken); the catch rule has its first live
checks; vscode-smoke covers function breakpoints, `setExpression`, two threads on one
breakpoint, a step over an `await`, restart and attach (76 checks). Item 4 (16b) is still
Windows-only. Commits `e8a7af2`, `7f9bde2`, `55baee1`.

**Done, in the order it was done.**

1. **Hit counts and logpoints in the harness** (`e8a7af2`). A breakpoint entry (initial, a
   `breakpoint_changes` re-send, `while_running`) may carry `hitCondition` and `logMessage`
   under their DAP names; a function breakpoint `hitCondition`; a scenario that sends a
   logpoint records `console`, the debugger's own output lines with `source`/`line`, never
   the program's stdout. Six controls. **`gates`**, on `corpus/Views` with four new markers
   (comments only): hexdbg honours every gate (`bigadd` once at i=200, `enqueue` hit==2 at
   i=2 and again at i=4 after a re-send resets it, the `wrapped5` logpoint written with a
   refusal in braces, `push1`'s unreadable hit condition stopping with its message).
   netcoredbg supports neither field (`gap`). **sharpdbg has two hit-count defects, read in
   its source**: it counts every hit *before* the condition runs (so `bigadd` never stops),
   and an unparsable hit condition silently never fires. Both worth filing upstream; **not
   filed** -- that is outward-facing and waits for a yes.
2. **A lambda parameter inside an argument** (`7f9bde2`). `eval::LambdaScope` is a
   thread-local stack of the bindings of every lambda body being evaluated, keyed by the
   expression's text; the binder's `argument()` asks it before the frame, and `LambdaLeaves`
   reads every visible binding, innermost first, so a nested lambda sees its outer
   parameter. Six new corpus rows answer (`p.IsOlderThan(p.Age - 1)`,
   `p.IsOlderThan(p.Home.City.Length * 10)`, `ReferenceEquals(p, youngest)`,
   `words[p.Name.Length - 2]`, `people.TrueForAll(q => q.Age <= p.Age)`,
   `people.Exists(q => q.Age > p.Age + 10)`), each the program's local and sharpdbg's answer.
   `ReferenceEquals` also needed **a reference to reach an `object` parameter**:
   `base_type_names` never listed `object` (`hierarchy` stops short of `System.Object`);
   the whole suite re-dumped green on the change.
3. **`_firstChar`**, decided by the user: answered from the text as `_stringLength` is.
   `StartsWith('C')` answers 2. With it, **a live string's first-character address** is
   the object's address plus `ICorDebugProcess5::GetArrayLayout`'s first-element offset
   (the runtime answers a string as a `char` array), not a `GetFieldValue` that answered a
   bare `E_INVALIDARG`; `StartsWith(p.Home.City)` now stops at
   `RuntimeHelpers.IsReferenceOrContainsReferences<T>`, a named placeholder.
5. **The catch rule, live**: `Person.AgePer(0)` (a division under the user's own catch) and
   `Person.Apply(p => p.Age / (p.Age - 27))` (a lambda under it) are refused by name where
   the oracles run the handler and answer -1 (`gap` on hexdbg, the rule doing its job). A
   lambda under a *CoreLib* catch is still unreached: `toSort.Sort(...)` stops at
   `RuntimeHelpers.GetMethodTable` before any comparison.
6. **vscode-smoke sessions 3 and 4** (`55baee1`): function breakpoint (binds to the
   method's `{`), `setExpression`, two workers released by a `Barrier` onto one breakpoint,
   `next` over an `await`, restart (VS Code emulates it: `terminate` with `restart: true`,
   then `initialize` and `launch` on the same `DebugSession`), and attach by pid to a
   program the test started. **76/76.**

**The bug item 6 found: two threads hitting one breakpoint at one synchronisation point
were reported as one stop.** The engine held a stop while `HasQueuedCallbacks` said
anything was queued *anywhere in the process* and merged by rank, a tie, so worker-1's hit
vanished. Now it asks per thread (the runtime's `ManagedEventQueue::HasQueuedCallbacks`
walks the queue for that thread's id) and a different thread's stop is deferred to the next
`continue`, reported without resuming. Measured with a DAP script and `HEXDBG_TRACE`
(which now logs `Held`, `Deferred` and `Stopped`): the pre-fix binary traced `Held
Breakpoint: callbacks queued somewhere in the process` and lost a stop; the fixed one lost
none in 40 runs. **And the merge had never done what DESIGN.md said**: the held stop was
`take()`n by an `if let` whose pattern then failed, so a step ending on a breakpointed line
reported `step` by accident. Fixing the merge made it report `breakpoint` on three step
landings (`nc-stepping`, `nc-break`); **the user decided `step`**, as both oracles report
it, and `StopReason::outranks` now says so pairwise (the rank is otherwise unchanged:
`Pause` still outranks `Step`, `Breakpoint` still outranks `Pause`).

**Measured.** `cargo test` **244**. `captures-osx-arm64` re-dumped three times; the last,
on the final engine (17:15Z–17:32Z), **39 of 39 green with nothing to triage**; negative
controls pass; `difftest.stale` over the three archives: 0 entries. Packed; the 09-25
generation kept as `captures-osx-arm64-2026-09-25-ea71a5b.zip`. **Platform axis**:
osx-vs-linux and win-vs-osx show only the `linq` corpus skew (marker at 113 against the
old 88) and `gates` exists only here; plus the thread-count race caught on the hexdbg arm
on win-vs-osx, `flaky` (`tools/triage_classes_platform_threads_race_hexdbg.json`).

**Two harness facts worth knowing, both cost time today.** `crossdiff` must be given the
pair in the order its adjudications were recorded -- **osx first against linux**, win first
against osx -- or every recorded platform entry misses and a green axis reads as dozens of
divergences. And `run.py --baseline` fingerprints differently from `crossdiff`: record a
platform judgement with `crossdiff --accept`, or it lands where `crossdiff` never looks.

**Where the three archives stand.** osx on `55baee1`'s engine and corpus; linux on
`ea71a5b`; windows on `8cae26f`.

**Next**, in order:

1. **Windows, on pull**: `cargo build --release`, `cargo test` (244), vscode-smoke (76; its
   first run of sessions 3 and 4 on Windows -- the attach session spawns `dotnet` from
   `DOTNET_ROOT` or `PATH`), re-dump whole. Expect `linq` to move exactly as here (the
   2026-09-28 classes in `adjudications/linq.json` should cover it; the paths hang on the
   locals' order, which is the compiler's, so check) and `gates` to be new and green. Then
   **item 16b**, unchanged: `nc-evalarraysindexers` with the hexdbg arm under
   `DOTNET_ReadyToRun=0`, dumped to a scratch directory, and the HRESULT `dictis[4]` names.
2. **Linux re-dump** (`--docker`; commit first, it is a clean clone), so all three archives
   are on one engine; then triage the platform axis and prune the `linq` entries that are
   stale only on the older archives.
3. **Static calls on a BCL type name are not bound**: `string.IsNullOrEmpty(x)`,
   `object.ReferenceEquals(a, b)`, `System.Array.Sort(...)` all answer "The name 'string'
   does not exist". Found today; the identity row is spelt unqualified because of it.
4. **A §8 question for the user**: `RuntimeHelpers.IsReferenceOrContainsReferences<T>` (a
   pure function of the type) as an intrinsic, which is the next wall for every span-based
   string method with a live argument; `GetMethodTable` is the one in front of
   `List<T>.Sort`. Not asked yet.
5. `stackTrace` for a thread mid-continue -- VS Code asks for the thread that has just
   continued from its breakpoint at the moment another thread's queued stop is delivered --
   answers `EnumerateChains failed: 0x8013132D`; seen once in three smoke runs. An empty
   stack, or the one it had, would be the better answer.
6. §4A's next rows: `modules`/`loadedSources`, then `source`, exception options,
   `completions`, `stepInTargets`.

**Earlier: 2026-09-25 (Mac, evening): the exception-clauses zip landed, all three archives
re-dumped on `8cae26f`, the platform axis triaged (200 rows, eight classes) and the
three-platform prune done (54); then item 16 measured (the platform, not the patch), and
item (b) built — a call on a lambda parameter, four rows answering — and §4A's first three
rows: logpoints, hit counts, `breakpointLocations`, 53 smoke checks.** Items (b), (c) and
(d) of the Windows list below, done.

**Done, the carry-in first.** `captures-win-x64.zip` verified by content (38 directories, 190
files, every `taken` 2026-09-25 between 04:42Z and 05:04Z, runtime 10.0.1); the 09-23 directory
moved aside as `captures-win-x64-2026-09-23-dir`. `cargo build --release`, `cargo test` **232**
— after a false failure worth knowing: `tests/linq.rs` panicked at an *unverified breakpoint*
("No symbols have been loaded for this document yet"), because `tests/common::built` only
built the corpus when the dll was missing, and the Mac's `Linq.dll` was from 09-23 while
`Program.cs` gained six rows on 09-24. Rebuilding the corpus fixed it, and `built` now
rebuilds when the source is newer than the dll. `captures-osx-arm64` re-dumped whole
(15:42Z–15:59Z, 17 minutes): **38 of 38 green with nothing to triage**, `words.Max` answers 7
as predicted. The container run for `captures-linux-arm64` (16:01Z–16:17Z, CoreLib 10.0.12,
.NET 9 at 9.0.20, image cached): 37 green and **`stepping` re-opened 6 rows on the
netcoredbg-vs-hexdbg pairing** — the await-continuation race the file already records as
`flaky` on netcoredbg net10-vs-net9, caught on the hexdbg pairing for the first time:
netcoredbg had Main's continuation inline (13 frames) and hexdbg had it dispatched from the
pool (6; 7 while in the lambda), each a coherent stack at the same top line. `flaky`,
`tools/triage_classes_linux_exception_clauses.json`. Commits `c4a4d82` (win-vs-osx) and
`af984d7` (both Linux crossdiffs, the prune).

**The platform axis re-opened 200 rows in eight classes, all recorded, all three crossdiffs
green.** win-vs-osx: the 19 `dictis[...]` spellings a fourth time (70 rows), now with
**Windows answering** — the 17 present keys read a string since §8 admitted
`Unsafe.IsNullRef`/`As` on 09-24, and `dictis[5]`/`dictis[i7]` take the KeyNotFound path to
the `System.SR` static — while the Mac still refuses at the `EqualityComparer<int>` static
with a bare E_FAIL before the lookup runs; three classes, `gap`
(`tools/triage_classes_platform_exception_clauses.json`). win-vs-linux: the same 70 against
Linux's `CORDBG_E_CLASS_NOT_LOADED`, plus the continuation race seen from this side (30 rows:
6 counts and 24 per-frame names lined up by index), `flaky`
(`..._exception_clauses_linux.json`). osx-vs-linux: only the race (30 rows,
`..._osx_linux.json`); the 09-23 Mac-vs-Linux `dictis` entries still match because neither
Unix side moved. Finding 1 — three platforms, three answers to one static read — stands
unchanged, with its consequence now visible: **Windows evaluates a dictionary indexer and
neither Unix box can.** Still `gap`, still item 16, which this box could measure (install
10.0.1 beside 10.0.11 and run `nc-evalarraysindexers` with the hexdbg arm).

**The prune: 54 stale, 54 pruned, 0 left**, the same 16 stale rules left for a person. Every
one a hexdbg-pairing sentence a later engine superseded: the `words.Max` generations
(no-overload, array interfaces, `Unsafe.As`, lambda-member), the 19 `dictis` placeholder
entries, `Unsafe.As` (10), M2b's refused property rows in `nc-evaluate` (10), the four
thread-id iterator rows, the output-inference pair, `Take`/`Where`, `span[3]`, and one
`setBreakpoints` line in `collections`. All three archives 38 green from the dump afterwards;
negative controls pass; both Unix zips re-packed, the previous ones kept as
`captures-osx-arm64-2026-09-23.zip` and `captures-linux-arm64-2026-09-23.zip`.
`difftest.stale` over the three says 0, and this time it is a clean bill: all three archives
are on one engine.

**Item 16, measured the same evening, and the answer is the platform.** Runtime 10.0.1
installed beside 10.0.11 in its own directory (`~/.dotnet-10.0.1`; `DOTNET_ROOT` points the
hexdbg arm at it while the SDK stays on `PATH` for the corpus build; the debuggee's CoreLib
path in the DAP log is 10.0.1's). `nc-evalarraysindexers`, `nc-evaluate` and
`nc-exceptionbreakpoint` with the hexdbg arm on 10.0.1: **every static read still answers a
bare `E_FAIL`**, the run is green against the 10.0.11 entries with nothing to triage, and
hexdbg's captures on the two runtimes differ in no leaf but ten native handle addresses. So
the Mac's `E_FAIL` is macOS's ICorDebug, not the CoreLib patch, and the 216 platform entries
that cited item 16 are re-noted with the measurement, verdict unchanged. Item 16 in the list
below records the open half: why `EqualityComparer<int>` is loaded at this stop on Windows
and on neither Unix box. **One experiment towards it, same evening:** with
`DOTNET_ReadyToRun=0` in the debuggee the Mac's read answers
`CORDBG_E_STATIC_VAR_NOT_AVAILABLE` instead of `E_FAIL` — the instantiation found, its
statics never allocated. So it is three states, not two: never loaded (Unix, precompiled
code), loaded but uninitialised (Mac, JIT code), loaded and initialised (Windows). Item 16
in the list has the reading and the hypothesis; the discriminating run belongs to the
Windows box.

**Item (b), built the same evening by a worktree agent and integrated here: a call on a
lambda parameter.** `eval::binder::evaluate_as_value_from` is the chain walk with its root
already in hand — the `LambdaArg`'s live value, else the primitive the interpreter holds it
as — guarded by `rooted_at` so only a chain hanging off exactly the parameter's plain name
is rebound; the call itself binds and runs exactly as a call on a local. Refused by name:
a parameter used *inside* a call or index argument (`p.Name.StartsWith(p.Home.City)`; the
next increment for the lambda body), a parameter with neither reading, and a shape neither
walk takes (`p?.Age`, a named argument). No `cil` change, no §8 decision. **Four corpus
rows answer, each a local the program computed and each what sharpdbg answers:**
`people.FindIndex(p => p.IsOlderThan(30))` 0 (the user's own method, overload resolution
on `Person`), `people.FindIndex(p => p.Age.ToString() == "27")` 1,
`people.Exists(p => p.Name.ToString() == "Bo")` true, `nums.Last(n => n.ToString() == "7")`
7. `cargo test` **234**. `linq` re-dumped on the Mac: 34 rows in four classes
(`tools/triage_classes_lambda_call.json`), green, commit `ac2bf9d`.

**Measured, and the hope did not survive it: no `string` method with an argument answers
on a live string today**, and none stops in the binder — each stops where the same call on
a local would. `p.Name.StartsWith("B")` gets further than the old refusal said: the live
string's span is taken, `CompareInfo.IsPrefix` is reached, and it stops taking the address
of a field of the *literal argument* `"B"`, a string the evaluation holds as text (`ldflda`
on `Value::Str`; an interpreter limit, not a placeholder). `StartsWith('B')` is plain IL
and stops reading `String._firstChar` on the live string, which ICorDebug refuses with
`E_INVALIDARG`. **A decision for the user, not taken:** `memory.rs` answers `_stringLength`
as a pure function of the text in hand; `_firstChar` (the first UTF-16 unit, `'\0'` when
empty) is the same rule and would make `StartsWith(char)` answer. `EndsWith(char)`,
`Contains`, `Equals`, `IndexOf` reach an `Unsafe` placeholder; `ToUpper` would store the
culture's lazily-made `TextInfo` into the live `CultureInfo` and is refused as a write.
Two walls worth a later item: `ldflda` on a built string (every literal argument to a
span-based CoreLib method) and `_firstChar`.

**The platform axis on `linq` is skewed, not divergent:** win-vs-osx re-opens two rows on
every arm, the breakpoint line and the stop key, at 74 against 88 — the corpus moved the
marker eight lines and only the Mac's archive is on the new corpus. Not triaged (the
README's archive-skew lesson); it clears when Windows and Linux re-dump. Two `linq`
entries are stale on this archive and current on the other two; not pruned for the same
reason.

**And the first §4A protocol rows, built the same evening by a second worktree agent and
integrated here: logpoints, hit-count breakpoints and `breakpointLocations`.** Three
capabilities now advertised: `supportsHitConditionalBreakpoints`, `supportsLogPoints`,
`supportsBreakpointLocationsRequest`. `engine::hitcount` parses `N`, `== N`, `>= N`, `> N`,
`< N`, `<= N`, `% N`; a hit counts only when the condition passes (VS Code's rule); a
`setBreakpoints` for the file resets the counts; function breakpoints honour a hit count too;
an unreadable hit condition binds with a `message` and the first hit stops with the same
message on a `breakpoint` event, never gated silently. `engine::logpoint` renders
`{expr}` through the evaluator in the top frame, a refusal in place in braces, `{{`/`}}`
literal, emits an `output` event (`console`, with `source`/`line`) and resumes.
`breakpointLocations` answers the span each line would bind to, from the PDB before the
module loads (one per line and method, since `setBreakpoints` binds by line). All of it sits
in the stop path where a condition already gates (`session.rs`). `cargo test` **241**
(three live tests in `tests/gates.rs` on the `Views` loop, serialised by a mutex: three
engines launched concurrently from one test process crashed the test binary outright on
this Mac, no panic, no verdict — worth knowing before a fourth live test joins a file).
**vscode-smoke 53 checks, all passing, on this Mac** — its first run here: `extension.js`
had `hexdbg.exe` hardcoded and `@vscode/test-electron` needed bumping for VS Code 1.110+'s
renamed macOS executable (`vscode-smoke/README.md` records both). Session 2 now sets a
conditional, a logpoint and a `% 2` hit count before launch and checks `breakpointLocations`
on a line, a range and past EOF. The smoke-gap list loses hit counts. **The harness cannot
send either new field yet**: `capture.py`'s `_breakpoint_request` passes `line` and
`condition` only, so a scenario cannot ask; the engine's live tests and the smoke are the
coverage until it does. `captures-osx-arm64` re-dumped whole on the merged engine
(17:37Z–17:55Z): **38 green, nothing moved.** The container run for `captures-linux-arm64`
on the merged commit (`ea71a5b`, 17:56Z–18:12Z): **38 green, nothing to triage.** Both
Unix zips re-packed; the morning's generation kept as `captures-*-2026-09-25-8cae26f.zip`.
`difftest.stale` over the three: 0. The platform axis re-opened one thing: the
thread-count race caught netcoredbg/net9.0 on the four-thread side in the Mac's second
archive, against three on both Windows and Linux — `flaky`, two entries files
(`tools/triage_classes_platform_threads_race_net9*.json`). **What is left open on the
axis is corpus skew, not divergence:** `linq` on both Windows pairings, two rows on every
arm (the marker at 74 against 88), until Windows re-dumps on the new corpus; the Mac and
Linux archives agree on `linq` already.

**Where the three archives stand.** `captures-osx-arm64` and `captures-linux-arm64` are on
`ea71a5b` (item (b) and the §4A rows); `captures-win-x64` is on `8cae26f`, two features
behind. The arm-vs-arm axis is green on all three; the platform axis is green except the
`linq` skew. **Windows, on pull:** `cargo build --release`, `cargo test` 241, `vscode-smoke`
(53 checks; its first run on Windows since the Mac fixes — `extension.js` now picks the
binary by platform), re-dump whole, expect `linq` to move exactly as on the Mac (four rows
answering, `StartsWith("B")` at the built-string wall, the breakpoint line at 88/96) and
nothing else, then the item 16b measurement under `DOTNET_ReadyToRun=0`. The two `linq`
entries stale on the Unix archives prune once Windows is re-dumped.

**Next**, in order: give the harness `hitCondition` and `logMessage` (pass them through
`_breakpoint_request` as `condition` is, record `console` outputs with `source`/`line`, a
scenario on the `Views` loop) so the two features are diffed rather than only tested; the
lambda body's next increment — a parameter inside a call or index argument (`p.M(p.X)`, a
nested lambda reading an outer parameter), which needs `argument()`/`fold` to resolve leaves
through `LambdaLeaves`; the `_firstChar` decision above; item 16b, the *why* above, which
decides
whether the dictionary indexer can ever answer on Unix; a corpus row that throws under a
CoreLib `catch`, to give the catch rule a live check; the smoke gaps. **Windows, on pull:**
nothing to re-dump — its archive is on this engine and the axis is green across it — but
one three-minute measurement: `nc-evalarraysindexers` with the hexdbg arm under
`DOTNET_ReadyToRun=0`, dumped to a scratch directory, and the HRESULT the `dictis[4]`
refusal names (or the answer, if it still answers). Item 16 says what each outcome means.

**Earlier: 2026-09-25 (Windows, morning): exception clauses — `leave`, `endfinally`, `finally`
and `fault` handlers, and the catch rule. `words.Max(w => w.Length)` answers 7.** Item (a) of
the lists below, done.

**Done.** The clauses come from the image, not ICorDebug: `GetMethodProps` returns the method's
RVA (now kept in `MethodProps::rva`), `cil::header` parses II.25.4's method header and EH
sections over a reader, and `engine::pe` reads bytes by RVA from the assembly file with the
section table cached per module (`Module::image`) and each method's clauses cached once per
session (`Module::exception_regions`). **The header's code size must equal the IL length
ICorDebug returned, and unreadable clauses are an error, never an empty table**, since a body
run without its clauses skips every `finally`. A dynamic or in-memory module has no file and
refuses by name. `image_bytes_at_rva` (the array-initialiser reader) now goes through the same
cached image.

In `cil`: `leave` empties the stack and runs, innermost first, the `finally` of every block it
leaves, skipping one that also contains the target; `endfinally` moves to the next handler or
the target (`Frame::pending`, a stack, because a handler can hold a `try` of its own). **A
throw first asks every live frame whether its `ip` is inside a `try` with a `catch` or filter
and refuses if one is** ("the program would have handled this: … the interpreter does not run
catch handlers"). This happens before any `finally` runs, as the CLR's first pass does, and without
checking whether the catch matches. Otherwise the exception unwinds through each frame's
`finally`/`fault` handlers, and a handler that throws replaces it. **A lambda that fails
under a live `catch` is refused the same way**: the engine reports a throw in a lambda as a
plain `MemoryError`, which `cil` cannot tell from any other failure. Every decoded opcode now
has an arm, so the interpreter's catch-all is gone.

**Measured.** `cargo test` **232** (5 header tests, 9 interpreter tests; `tests/linq.rs` now
pins `words.Max` to 7 and to the program's `longestWord`). `captures-win-x64` re-dumped whole
(2026-09-25, 04:42Z–05:04Z): **one row moved**, 4 divergences in one class, all against
netcoredbg, which cannot parse a lambda; sharpdbg answers 7 too. Recorded as `gap` on
netcoredbg (`difftest/tools/triage_classes_exception_clauses.json`, coverage clean). 38 green
from the archive, negative controls pass, zip re-packed; the ed0682f archive is kept as
`captures-win-x64-2026-09-24-lambda.zip`. The catch rule refused nothing in the corpus, because
no row throws under a `catch` yet. `difftest.stale` says 422 on this box; not pruned.

**Docs.** `EVALUATOR.md` §8 has the entry; the difftest log has the day; `hexdbg/DESIGN.md` §9
and `difftest/README.md` now name `vscode-smoke` as the check difftest cannot make.

**Next**, in order: (b) a call on a lambda parameter (`p.Name.StartsWith("B")`, the binder's
receiver); (c) **the Mac re-dumps `captures-osx-arm64` and (clean clone, `--docker`)
`captures-linux-arm64` on this commit** and triages. Expect `words.Max` to move to 7 the same
way, plus yesterday's expected changes from `ed0682f`. Then the three-platform prune. (d) item
16. A corpus row that throws under a CoreLib `catch` would give the catch rule a live
check; none exists. The smoke gaps below are unchanged.

**Earlier: 2026-09-24 (Windows, afternoon): hexdbg debugs in real VS Code — `vscode-smoke/`,
43 checks over two sessions, all passing on VS Code 1.138, first run.** The two blocks below
are the same day's earlier work.

**Done.** `vscode-smoke/` is an integration test, not the Phase 8 extension: a throwaway
extension registers the `hexdbg` debug type against `target/release/hexdbg.exe` and a DAP
tracker records every message; `@vscode/test-electron` runs it in a **portable** VS Code with
a throwaway profile. Session 1 drives the Linq corpus (breakpoint on a multi-line statement,
stack, locals and a `List<Person>` expanded, `evaluate` in `watch`/`hover`/`repl` including the
object lambdas, a refusal arriving as a clean DAP error, step over, run to exit). Session 2
drives its own `debuggee/` (a conditional breakpoint `i == 3` stopping once with `i`/`total`
right, breakpoints changed while stopped, step in to the callee and out again, the `all`
exception filter on a caught exception plus `exceptionInfo`, pause of a spinning thread,
`setVariable` ending the loop, exit code 0). No request unanswered, none slower than a second,
the only failed response the deliberate refusal. **Run it after any change to the DAP
surface** (`CLAUDE.md` now says so): `cd vscode-smoke && npm install && npm test`.

**Two things worth knowing, both recorded in `vscode-smoke/README.md`.** The installed VS Code
refused to start ("Code is currently being updated", an updater mutex), so the test downloads
its own portable build and never touches the installed one. And the debuggee lives in
`debuggee/`, **not** `target/`: the root `.gitignore` ignores every `target/` for Cargo, and the
first layout would have committed the test without its program, silently.

**Next**, unchanged from the block below: (a) exception clauses, `leave` and `endfinally`,
with the catch-region safety rule; (b) a call on a lambda parameter; (c) the Mac/Linux
re-dumps on `ed0682f` and the three-platform prune; (d) item 16. Smoke gaps worth closing when
their feature is touched: function breakpoints, hit counts (not supported yet —
`supportsHitConditionalBreakpoints: false`), `setExpression`, restart, attach, multi-thread
stops, async.

**Earlier the same day (Windows): predicates over objects — a lambda
parameter is bound to the live value and a chain rooted at it walks like a local — and a
JIT placeholder the heap-stage-1 check had been missing.** The morning's block follows.

**Done.** `LambdaArg` (`eval::mod`) binds each parameter two ways: the C# primitive the fold
computes with, and the live `ICorDebugValue` a chain walks from; `invoke_delegate` no longer
refuses a non-primitive argument (a use it cannot serve is refused instead).
`evaluate_chain_from` is the Phase 1 walk with its root in hand (the step loop moved out as
`walk_steps`), so `p.Age`, `p.Name.Length`, `p.Home.City` and a computed property through its
getter all read the way a local's members do. **Refused by name, each deliberately:** a call on
a parameter (`p.Name.StartsWith("B")` — the binder resolves receivers against the frame; that
is the next increment for it), a member of a parameter held only as a value, and a chain that
ends at an object.

**The Linq corpus gained six object-predicate rows** (a `Person`/`Address` pair, each answer
also a local the program computed). They use `List<T>`'s own `FindIndex`/`FindLastIndex`/
`Find`/`Exists`, because `Enumerable`'s operators on a `List<T>` stop at `TryGetSpan` →
`GetMethodTable` before any lambda runs. **Four answer, and match the program and sharpdbg**
(2, true, 2, the `Person` 'Bo'); netcoredbg cannot parse a lambda.

**The finding: `Unsafe.Add` was a placeholder the check did not see.** Its IL is
`typeof(T).ToString(); throw new PlatformNotSupportedException();` (so are `ReadUnaligned`'s and
`WriteUnaligned`'s); the heap-stage-1 check matched an exact six-byte `newobj; throw`, so the
interpreter *ran* it — `p.Initial` (`Name[0]` → `String.get_Chars` → `Unsafe.Add`) and the
archived `span[3]` both stopped at `GetMethodTable` inside `typeof(T).ToString()`, one unrelated
wall from "threw PlatformNotSupportedException". Found by `HEXDBG_EVAL_TRACE` on a wall that made
no sense for `Name[0]`. `cil::opcode::throws_unconditionally` now states the rule the 09-23 note
gave in words: an `[Intrinsic]` body that is straight-line code ending in `newobj; throw`, with no
`ret`, branch or `leave`, is a placeholder. Two unit tests. Answering `Unsafe.Add` would be
pointer arithmetic on a managed pointer — a §8 decision, not taken.

**`words.Max(w => w.Length)` now runs every element through the lambda and stops at `leave`**
(`MaxInteger`'s `using`). **A sentence bug, found and fixed:** a `\`-newline continuation lost
through a shell heredoc put eighteen spaces into three new refusals *and* into the thread-id
sentence committed this morning (`4fd6f4b`), whose four fingerprints were recorded on it; fixed
before the Mac dumped, the rows re-triaged, and `tests/linq.rs` now rejects a doubled space.

`cargo test` **218**. `captures-win-x64` re-dumped whole (one date), **55 rows in ten classes**
(`difftest/tools/triage_classes_lambda_members.json`, coverage clean), 38 green, negative
controls pass, zip re-packed. The Mac re-dumps on this commit, not on `4fd6f4b`.

**Next**, in order: (a) **exception clauses, `leave` and `endfinally`**, scoped: `GetMethodProps`
already returns the method RVA (dropped in `metadata.rs`), `image_bytes_at_rva` already reads the
PE file (wants a per-file cache — CoreLib is large), parse the fat header's EH sections (ECMA
II.25.4.5–6) into the `Body::exception_regions` the interpreter already carries; `leave` runs the
enclosed `finally` handlers innermost first, `endfinally` resumes. **And a safety rule in the same
change:** a throw inside a `try` that has a `catch`/`filter` handler must be *refused*, not
reported as "the evaluation threw" — today it would be, where the program catches it. `run_top`
leaves the frame's `ip` on the throwing instruction, which is where to check. `words.Max` waits
on nothing else. (b) a call on a lambda parameter (the binder's receiver). (c) the Mac/Linux
re-dumps and the three-platform prune. (d) item 16.

**Earlier the same day (Windows, morning): both §8 decisions taken by the user and built —
`Unsafe.IsNullRef` and `Unsafe.As<T>(object)` answered, `Environment.CurrentManagedThreadId`
read from the debuggee — and the "313 rows wait on them" figure turned out to be 29.** The
Mac's evening block (step 9) follows this one.

**Done 2026-09-24 (Windows).** First the carry-in: `808ff5f` pulled, `cargo test` 212,
`captures-win-x64` re-dumped on the step-9 engine — **38 of 38 green with nothing to triage**,
the Mac's two `array_interfaces` fingerprints matched here as predicted. That archive is kept as
`captures-win-x64-2026-09-24-am.zip` (the 09-23 one as `captures-win-x64-2026-09-23.zip`).

**Then the two decisions, recorded in `EVALUATOR.md` §8 with their reasons:**

- **`IsNullRef` and `As<T>(object)` admitted; `AsPointer`, `As<TFrom,TTo>(ref)` and every
  other placeholder still refused.** The placeholder refusal moved onto the body
  (`Body::placeholder`) so the interpreter makes it *after* asking; the engine only *names*
  the method (`Memory::jit_intrinsic`) and the interpreter answers on the raw arguments
  (`cil::JitIntrinsic`). **It is not in `Memory::intrinsic`, and that was measured:** the first
  build put it there, re-dumped the whole suite, and moved *nothing* — `intrinsic` is handed
  arguments with pointers followed and boxes opened, so it was asking `IsNullRef` of the string
  the entry held. A trace showed it; the lesson is the same as heap stage 1's: check that the
  rows you meant to move actually moved before believing a green run.
- **`Unsafe.NullRef<T>()` is not a throwing placeholder.** It is `AsRef<T>((void*)0)` and runs,
  leaving `NativeInt(0)`; `IsNullRef` answers true on exactly that (a missing key's road).
- **`CurrentManagedThreadId` admitted as a named read, in `call_out`, not as an intrinsic** —
  frame → chain → `ICorDebugThread::GetObject` → `_managedThreadId`. **Built, and on the
  corpus it has nothing to read:** the linq main thread has *no* `System.Threading.Thread`;
  the runtime makes one lazily on the first `Thread.CurrentThread`, and the FCall reads the
  id from the native thread, which ICorDebug does not expose. The first build leaked
  `E_POINTER` from `peel` reading the type of that null reference; it now refuses by name.
  **The same null is why `session.rs`'s thread names always fall back** to "Main Thread" /
  "<No name>" — `.ok()` swallows it. Not a bug in the output, but the name read has probably
  never succeeded for a thread that never touched `Thread.CurrentThread`.

**What actually moved, and a correction to the 09-23 record.** The stage-1 table said 303
rows stop at `AsPointer` "reached through `Unsafe.IsNullRef`" and 10 at `Unsafe.As` for
`Delegate.Method`. **Both were wrong in their attribution:** only the 19 `dictis[...]`
spellings were `IsNullRef`; the `$exception` getters and `Delegate.Method` reach `AsPointer`
through **`ObjectHandleOnStack.Create(ref T)`** — a raw address handed to a QCall
(`GetStackFramesInternal`), a correct refusal that nothing here changes; and the 10 `Unsafe.As`
rows were **`HasSingleTarget (System.Delegate)`**, not `Method`. Measured by diffing the two
archives value by value:

| rows | 09-24 am | now |
|---|---|---|
| 17 found-key `dictis[...]` (message, type, success) | `AsPointer` via `IsNullRef` | **`"four"`/`"three"`/`"one"`, agree with netcoredbg** |
| 10 `HasSingleTarget (System.Delegate)` | `Unsafe.As` | **`true`, agrees with netcoredbg** |
| `dictis[5]`, `dictis[i7]` | `AsPointer` | `KeyNotFoundException`'s road, stops at the `SR` static (`gap`) |
| 4 LINQ iterators | FCall refused | the read, and no `Thread` object (`gap`) |
| `words.Max(w => w.Length)` | `Unsafe.As` | enumerates, reaches the lambda: **`w.Length`, a member of a lambda parameter, is not built** (`gap`) |
| 286 `$exception` getters, `Delegate.Method` | `AsPointer` | unchanged, rightly |

`cargo test` **216** (4 new interpreter tests: `IsNullRef` on a real pointer and on `NativeInt(0)`,
an admitted placeholder outside its shape still refused, `As` on a box hands back the box;
`tests/linq.rs` re-pinned to both new walls). `captures-win-x64` re-dumped whole on this
engine (2026-09-24, 05:17Z–05:39Z), `difftest/tools/triage_classes_unsafe_threadid.json`,
`triage_coverage.py` clean (7 claimed once), 38 green from the archive, negative controls pass,
zip re-packed. `difftest.stale captures-win-x64` says 408 against 326 on the old archive;
the difference is the entries for the rows that now **agree** (the found-key `dictis` rows,
`HasSingleTarget`) plus the classes this re-triage superseded.

**Do not prune from this box.** The Mac re-dumps `captures-osx-arm64` and (clean clone,
`--docker`) `captures-linux-arm64` on this engine, triages — expect exactly the seven rows
above to re-open on each Unix box, and the `dictis` platform rows (finding 1) to change
shape again, since the found-key road no longer reaches `AsPointer` on any platform; whether
the Unix boxes' static read still refuses first is the measurement — then prunes over three.

**Next**, in order: (a) **member access on a lambda parameter** (`w => w.Length`) — the
evaluator's lambda body reads a parameter whole only; `words.Max` now waits on nothing else,
and it is the first thing any real LINQ predicate over objects needs; (b) the Mac/Linux re-dump
and prune above; (c) item 16; then the Phase 2 leftovers and §4A's protocol items as before.
The thread-id read will answer on any program that has touched `Thread.CurrentThread`; no
corpus program has, so a scenario that does would be the check.

**Earlier: 2026-09-23 (Mac, evening): the heap-stage-1 zip landed, all three archives
re-dumped on one engine and the three-platform prune done (347); then resume step 9 built —
an array's runtime-provided interfaces, and the two C# ranking rules it turned out to need.**

**Done 2026-09-23 (Mac, evening), the carry-in first.** `captures-win-x64.zip` verified by
content (38 directories, every `taken` 2026-09-23 between 09:05Z and 09:16Z, runtimes ending
10.0.1, 190 files); the 09-19 directory moved aside as `captures-win-x64-2026-09-19-dir`.
`cargo build --release`, `cargo test` **209** (with `~/.dotnet` exported). `captures-osx-arm64`
re-dumped whole: **38 of 38 green with no new arm-vs-arm triage at all** — every Windows
fingerprint from the two stage-1 tables matched here. The container run for
`captures-linux-arm64` took about 17 minutes end to end (image cached; the suite itself
15:43Z to 15:59Z): 38 green, CoreLib 10.0.12, .NET 9 at
9.0.20, the clone's own untriaged count 0. Commits `05ace0b` (win-vs-osx) and `2a6ae67`
(both Linux crossdiffs, the prune).

**The platform axis re-opened 43 rows in four classes, all recorded, all three crossdiffs
green.** `tools/triage_classes_platform_heap_stage1.json` and `..._linux.json`, coverage
clean on all three reports. The 19 `dictis[...]` spellings on win-vs-osx and again on
win-vs-linux: the Windows side moved to the `Unsafe.AsPointer` placeholder and neither Unix
side moved at all — **the prediction in the Windows block below, that the platform rows
would "move off `E_FAIL` onto the placeholder on every box", was wrong for both Unix boxes**,
because the static read comes *before* the placeholder in `get_Item` and neither Unix
runtime hands the static over. Finding 1 (three platforms, three answers to one static read)
stands exactly as written; still `gap`; item 16 is still the measurement. The other two
classes are the thread-count race in new shapes: sharpdbg's unnamed Main on Windows lined up
against the Mac's worker thread (`gap` on sharpdbg, as its win-vs-linux twin), and
netcoredbg/net10.0 caught on the four-thread side on the Mac against three on Linux (`flaky`,
four rows).

**The prune: 347 stale, 347 pruned, 0 left**, the same 16 stale rules left for a person.
Every one of the 347 was a pre-heap sentence — M2b's refused `$exception` getters (138), the
MethodSpec/`TargetSite` allocation (136), the old `dictis` `newobj` (19), `Delegate.Method`
and `HasSingleTarget` (10 + 10), `Exception.Message`, `WordCount` (9 + 9), `Where`/`Take`,
`FindAll`, `Contains(9)`, `method_with_exc()` — the entries the Windows box said not to prune
from there. All three archives 38 green from the dump afterwards. Both Unix zips re-packed,
the previous ones kept as `captures-osx-arm64-2026-09-22.zip` and
`captures-linux-arm64-2026-09-23-am.zip`.

**Then resume step 9, built and measured.** An SZ array implements `IList<T>`,
`ICollection<T>`, `IEnumerable<T>`, `IReadOnlyList<T>` and `IReadOnlyCollection<T>` with no
`InterfaceImpl` row anywhere (ECMA-335 I.8.7.1) and its class chain is `System.Array`'s.
`eval::memory` now says so (`SZ_ARRAY_INTERFACES`, `sz_array_element`, `is_array`,
`class_type_of`), the binder's `base_type_names` reads it, `implements` answers it (and
reports array covariance — `IList<U>` for a base `U` — as an *incomplete* walk, so `words is
IEnumerable<object>` refuses rather than answering false), and `interface_target` dispatches
a call through one of the five on an array receiver the way the CLR's interface stub does:
to `System.SZArrayHelper`'s generic method **of the same name**, instantiated at the element
type (`Array.CoreCLR.cs`, "READ THIS BEFORE YOU WORK ON THIS CLASS"). `HEXDBG_EVAL_TRACE`
shows the road: `Enumerable.Max` → `MaxInteger` → `SZArrayHelper.GetEnumerator`.

**Finding the overload was half of it; the other half was two C# rules the binder did not
have.** With `string[]` assignable to `IEnumerable<string>`, `words.Max(w => w.Length)` was
*ambiguous* between the ten `Max` overloads taking a selector, because a lambda fits each by
arity. §12.6.4.5's clause for a lambda now ranks them: the lambda's return type is inferred by
typing its body (`lambda_body_type`, the Windows output-inference work, never by running it),
identity to the delegate's return type wins, else the better conversion target (`int` over
`int?`, `int` over `long`; `implicit_between`). That leaves `Max<TSource>(…, Func<TSource,
int>)` tied with `Max<TSource, TResult>(…, Func<TSource, TResult>)` once `TResult` is `int`,
which §12.6.4.3's more-specific-parameter rule breaks on the *declared* shapes, the ones
still carrying `!!n` (`specificity`). Both are unit-tested; `crates/engine/tests/linq.rs`
is a new live test that pins the whole road by the wall it stops at; the live-test helpers
moved to `tests/common/mod.rs`. `cargo test` **212**.

**Two rows moved, and the whole-suite re-dump says only two.** `words.Max(w => w.Length)`
stops at `Unsafe.As` — `SZArrayHelper.GetEnumerator<T>`'s first line and the placeholder
`Delegate.Method` already stops at, so it joins item (a)'s question. `words.Count(w =>
w.Length < 3)` used to bind `MemoryExtensions.Count<T>(ReadOnlySpan<T>, T)` and fail CS0411;
it binds `Enumerable.Count<TSource>(…, Func<TSource, bool>)` and stops with `nums.Count(n =>
n > 3)` at `RuntimeHelpers.GetMethodTable`. `captures-osx-arm64` re-dumped whole on the
feature engine (a first attempt was stopped and restarted because the binary predated a
test-only edit and the adapter said so on every scenario — rebuild `--release` right before
a dump, after any edit under `hexdbg/crates`, tests included): 37 green as they were, `linq`
re-opened on exactly those two rows, `tools/triage_classes_array_interfaces.json`, 38 green
from the archive, negative controls pass, zip re-packed.

**Where the three archives stand.** `captures-osx-arm64` is on the step-9 engine;
`captures-win-x64` and `captures-linux-arm64` are on `b097e31`, one feature behind, and the
platform axis is green across that difference because the two rows that moved are hexdbg
arm-vs-arm rows whose platform twins never existed. **Do not prune until Windows and Linux
are re-dumped on this engine** (the Linux re-dump is a `--docker` run from a clean clone, so
push first). `python3 -m difftest.stale` over the three says 0 today, which is exactly the
"prune quietly does nothing" state the tool's help warns about, not a clean bill.

**Next**, in order: (a) the §8 decision on `Unsafe.IsNullRef`/`AsPointer`/`As` — 313 rows on
Windows and now `words.Max` too; the `Environment.CurrentManagedThreadId` decision (four
LINQ iterator rows); item 16 (a Mac run on 10.0.1 would do it from this box: install the
runtime beside 10.0.11 and run `nc-evalarraysindexers` with the hexdbg arm); array covariance
in `implements` and `interface_target` if a row ever asks for it; and the Phase 2 leftovers
ROADMAP §7 lists (hex formatting, `$returnValue`, a `Static members` node) or §4A's cheap
protocol items (`hitCondition`, logpoints, `breakpointLocations`), none of which has a row
yet. Windows, on pull: `cargo build --release`, `cargo test` 212, re-dump, triage — expect
`words.Max` and `words.Count` to move on that box exactly as here and nothing else.

**Earlier the same day (Windows, second sitting): the three follow-ups to heap stage 1 —
array initialisers, box identity, output type inference — all built, one re-dump, 11 rows
re-triaged, 38 of 38 green, `cargo test` 209.** Directly below; the stage-1 block after it is
the same day's first Windows sitting.

**Done 2026-09-23 (Windows, second sitting).** Items (b), (c) and (d) of the stage-1 block's
"Next on Windows" list. (a), the §8 rule decision on `Unsafe.IsNullRef`/`AsPointer`/`As`, is
still yours to make and is still the largest thing between the suite and more answers (313 rows).

- **(b) Array initialisers.** `ldtoken` of a field pushes `Value::FieldHandle`, and
  `RuntimeHelpers.InitializeArray` (an FCall) is answered by `Memory::initialize_array`: the
  field's `FieldRVA` bytes, read **from the assembly file through its PE section table** (not the
  mapped image, whose layout differs by platform), decoded at the element type — which arrives as
  `VALUETYPE` for `char` and is mapped through `primitive_element_type`, the trap `zero_of`
  documents. `s.WordCount()` now fills its `char[]` and reaches `String.Split`, whose span
  constructor stops at `MemoryMarshal.GetArrayDataReference`, a self-calling JIT placeholder.
  That is the wall every span over an array meets, and the right place to stop.
- **(c) `Value::Boxed` is gone.** `box` allocates a `Built::Box` cell in the interpreter's
  heap; `unbox`, and a call on a boxed struct, get `ManagedPtr::BuiltBox` — a pointer *into*
  the box — so a mutation through one reference is what every other reads, as the CLR does.
  The arena test `a_write_through_unbox_is_seen_through_every_copy_of_the_box` is the case the
  old value-semantics box answered 0 for. `Interpreter::box_contents` is how an intrinsic, a
  lambda argument and a result see what a box holds. **The whole suite re-dumped with not one
  row moved by this**, which is the check that the corpus's boxing (every `Dictionary` null
  check) survived.
- **(d) Output type inference (§12.6.3.7).** `bind()` gains a second phase: a lambda whose
  parameter types are fixed is **typed, not run** (`lambda_body_type`: literals, parameters,
  primitive operators through `primitive::binary_type`/`unary_type` — the fold's own promotion
  functions, plus §10.2.11 constant conversion — conditional, primitive cast, `string.Length`),
  and the body's type fixes the delegate's return type parameter. Outside that subset the
  parameter stays unfixed and CS0411 stands. `nums.Select(n => n * 2)` and `nums.OrderBy(n =>
  n)` now bind `<int,int>` and stop at the iterator's base constructor.

**All four LINQ iterator rows (`Where`, `Take`, `Select`, `OrderBy`) now share one wall:
`Iterator<T>()` reads `Environment.CurrentManagedThreadId`, an FCall.** The managed thread id of
the stopped thread is readable without a func-eval (`Thread._managedThreadId` through
`ICorDebugThread::GetObject`), but it is program state, not a pure function of a value in hand,
so it is not an intrinsic under `eval::intrinsic`'s rule — a §8 decision like (a), not code.

`captures-win-x64` re-dumped whole (2026-09-23, one date), `difftest/tools/
triage_classes_initarray_boxes_inference.json` (11 claimed once), negative controls pass, zip
re-packed. **Still do not prune from this box**; the Mac re-dumps on this zip, not the morning's.

**Next on Windows**: (a) as above; then the `CurrentManagedThreadId` decision; then NEXT's
resume step 9, an array's runtime-provided interfaces (`words.Max(w => w.Length)`,
`words.Count(...)` binding `MemoryExtensions` because `string[]`'s `IEnumerable<string>` is
invisible to the binder).

**Earlier the same day (Windows, first sitting): the evaluator-owned heap, stage 1,
built and re-triaged — and it caught a wrong answer that allocation had been hiding.** The
account is the block directly below; the Mac and Linux blocks after it are the same day's
earlier sittings.

**Done 2026-09-23 (Windows): `EVALUATOR.md` §8 question 8, stage 1.** `newobj` on a class and
`newarr` now allocate in **the interpreter's own heap** (`Value::Built`, `cil::interp`'s
`Built` table), never the debuggee's: an object is a field map laid out from metadata with every
inherited field at its zero (`Memory::object_layout`), an array is an element list
(`Memory::array_type`), both have reference identity, both are bounded by two new budget lines
(`allocations`, `heap_values`), and a built object that reaches the result boundary is refused
**by the type it would have been** (`eval::built_result`) — stage 2, showing one, is still a
separate decision. `cargo test` **205** (197 + 7 heap tests + 1 string-field test). All 38 green
from the re-dumped `captures-win-x64` (2026-09-23, one date), negative controls pass. **336
rows re-triaged in eight classes** (`difftest/tools/triage_classes_heap_stage1.json`,
`triage_coverage.py` clean beforehand: 336 claimed once, 0 unclaimed, 0 contested). **All 377
"does not allocate" refusals are gone from the archive**; every one moved to a named wall.

**The finding: a JIT placeholder was one unrelated wall away from being answered as a throw.**
Several CoreLib methods are `[Intrinsic]` with an IL body that is only `throw new
PlatformNotSupportedException()` (`Unsafe.AsPointer`, `Unsafe.As`, 35 in `Unsafe`) or `throw new
InvalidOperationException()` (`RuntimeHelpers.IsBitwiseEquatable<T>`); the runtime supplies the
real body. Before stage 1 the `newobj` in them was refused as an allocation — **the right stop
for the wrong reason**, and the "Windows reads the static and refuses later at `newobj`" of the
`dictis[...]` notes was exactly this. With a heap the exception was **built**, and the first
stage-1 dump had `dictis[4]`, `nums.Contains(9)` and every `$exception.StackTrace`-family row
stopping only at an unrelated `System.SR.s_usingResourceKeys` read while formatting that
exception's message: with that one read possible, hexdbg would have said `dictis[4]` **threw
PlatformNotSupportedException** where the program says `"four"`. The engine now recognises the
shape in `method_body` — `[Intrinsic]` and a whole body of `newobj <ctor>; throw`, any exception
— and refuses by name, per `CLAUDE.md`. The lookup itself was right: the trace shows `Equals(4,
4)` finding the entry before the indexer's `Unsafe.IsNullRef` reached the placeholder.

**How it was found: `HEXDBG_EVAL_TRACE`.** A new opt-in diagnostic in `cil::interp` appends
every body the interpreter enters, indented by depth, with its arguments, to the file the
variable names. A refusal names the wall and not the road; this names the road. Use it the
next time a refusal's wall is in code the expression had no business reaching.

**What each class is now** (all `gap` on hexdbg unless said):

| class | rows | wall |
|---|---|---|
| `Unsafe.AsPointer` placeholder | 303 | `dictis[...]` ×19, `$exception` getters, `Delegate.HasSingleTarget` |
| `Unsafe.As` placeholder | 10 | `Delegate.Method` |
| `IsBitwiseEquatable<T>` placeholder | 1 | `nums.Contains(9)` |
| `Monitor.TryEnter_FastPath` | 9 | `StackTrace` taking a lock — a mutation, refusing is right |
| `ldtoken` of a field handle | 9 | `s.WordCount()`: the `new char[]{...}` initialiser's `InitializeArray` |
| `Environment.CurrentManagedThreadId` | 2 | `nums.Take(2)`, `nums.Where(...)`: the iterator's base constructor |
| built result refused by type | 1 | `list.FindAll(...)` — runs to completion, refused as a `List<int>` |
| netcoredbg reads a throw as a result | 1 | `method_with_exc()`: **gap against netcoredbg**; hexdbg now says "the call threw System.Exception" |

**Two smaller changes rode along, both measured before being made.** A refusal reading a field
of a value on the stack now **names the field** (`Memory::describe_field`) — the item 12 lesson,
and it is what showed the 220-row class was `System.String._stringLength`. And that field is now
answered for a string the evaluation built (`Memory::string_field`, UTF-16 code units — item 10's
fact for our own strings), which is what moved the `$exception` rows on to their real walls.

**`Keys`/`Values` are not in any diff, and that is worth knowing.** Their refusal changed to
"an evaluation does not write to the debuggee; the interpreter reached a field store" — true:
the getter is `_keys ??= new KeyCollection(this)`, the collection now builds in our heap, and the
next instruction caches it into the dictionary, which is netcoredbg#238's shape exactly. But the
rows exist only on hexdbg's side of a member-set comparison, so no arm is diffed against them
and `basics`/`views` stayed green. Nothing is wrong; nothing checks them either.

**Do not prune from this box.** `python -m difftest.stale captures-win-x64` says **653**; the old
allocation entries are among them and so are the Mac/Linux-only entries that never match here.
All three archives were one engine this morning and are not now. `captures-win-x64.zip` is
re-packed on this engine (the M5 pack kept as `captures-win-x64-2026-09-19.zip`). **The Mac re-dumps
osx and linux on it, triages (expect the same eight classes; the `dictis[...]` platform rows move
off `E_FAIL` onto the placeholder on every box, which may dissolve finding 1's `dictis` class),
then prunes over three platforms.**

**Next on Windows**, in order, replacing the resume list's step 7: (a) decide in `EVALUATOR.md`
§8 whether `Unsafe.IsNullRef`/`AsPointer`/`As` may be answered — they are pure questions about a
pointer the interpreter holds, 313 rows wait on them, and `CLAUDE.md`'s rule says refuse, so this
is a rule question and not code; (b) `ldtoken` of a field plus `RuntimeHelpers.InitializeArray`
(constant RVA data; `WordCount`'s next wall is `String.Split`'s spans); (c) `Value::Boxed`'s
reference identity, which §8 q8 assigned to stage 1 and which was **not** done this sitting;
(d) steps 8 and 9 of the resume list, unchanged.

Before that, **2026-09-22, Mac** — **the M5 zip landed, macOS re-dumped on the M5 engine and
triaged, the win-vs-osx axis green, and two settled findings overturned: macOS really does answer
a bare E_FAIL where Windows answers a CLR code, and the .NET 9 "patch axis" was a race.**
**Finished 2026-09-23 (Mac, morning): the Linux archive, both Linux crossdiffs, the three-platform
prune (70), all three archives on the M5 engine, every report green, pushed.** Before it, 2026-09-19,
Windows: **the evaluator-owned heap decided (`EVALUATOR.md` §8
question 8), M5 in both halves: the lambda half built, and the LINQ half taken as far as it
goes**, and before them the same day **item 12, and the two HRESULTs it turned out to be
about.** Before it, the same day on the Mac: **the platform axis fully triaged for the first
time, all three crossdiffs green.** Before it, on 2026-09-18 (Mac): **the three-platform
prune, finished at last — 1304 stale entries pruned with all three archives on one engine,
and one new divergence class triaged.** Before it, the same day on Windows: **item 11, `may_be_uninitialised`, built and
re-triaged** (fourth sitting), **item 10, `SortedList`'s `E_INVALIDARG`** (third), **item 9,
M4, the indexer expression** (second) and item 8a verified (first),
2026-09-17 Windows (item 8a written), 2026-09-15 Windows (evening, a review), 2026-09-15 Windows (day),
2026-09-15 Mac (morning) and 2026-09-14 Mac (night). Before that 2026-09-14 Windows,
2026-09-13 Windows (evening), 2026-09-13 Mac (evening), 2026-09-13 office (Windows),
2026-09-12 (Windows, two sittings), 2026-09-10 (Windows) and 2026-09-09, Mac (evening).
Read this first, then `WHY-RUST.md`, then `ROADMAP.md`.

**Done 2026-09-22 (Mac): the M5 zip carried in, `captures-osx-arm64` re-dumped on the M5
engine, both halves triaged and green, the win-vs-osx crossdiff triaged and green — and two things
this file recorded as settled are not what it said.** Commits `03e5441` (the arm-vs-arm triage) and
`211ae69` (the platform axis). **Still open at the time of writing: the Linux archive, and
therefore the prune and the two `*-vs-linux` crossdiffs** — the container run is going
(`mcr.microsoft.com/dotnet/sdk:10.0` moved to a new patch, so the image is a full re-pull on a
slow link, not the cached build), and the end of this block says what to do when it lands.

**The zip, verified by content rather than by name:** 38 scenario directories (`linq` present),
every `_meta.json` `taken` on 2026-09-19 between 10:58Z and 11:19Z, runtimes ending `10.0.1` —
the third pack, exactly as "Resuming on Windows" said to check. The item 11 generation it
replaced was moved aside, not deleted. `cargo build --release`, then `cargo test` **197** — and
the first `cargo test` was **red**, `basics.rs` dying after 60 s in `launch: Timeout("the runtime
to start in the debuggee")`, because the shell had the 8.0-only `dotnet` on PATH. That is the
trap the 2026-09-18 section records; it bit again because the export was made for the difftest
step and not for the cargo gate. **Export `~/.dotnet` before `cargo test`, every time.**

**The re-dump: 38 on one date, 33 green as they were, 39 untriaged rows in five scenarios, four
classes.** `tools/triage_classes_osx_m5.json` is the table, `triage_coverage.py` said 39 claimed
once, 0 unclaimed, 0 contested before anything was recorded, 38 of 38 green from the archive
afterwards, negative controls pass.

**Finding 1 — macOS answers a bare E_FAIL, and item 12's "not E_FAIL at all" was true of
Windows only.** Item 12 was raised on the Mac against a bare `E_FAIL` (the `dictis[...]`
measurement of 2026-09-18), and the Windows sitting that built it found `E_FAIL` on none of the
28 rows it re-opened — `CORDBG_E_CLASS_NOT_LOADED` and `CORDBG_E_STATIC_VAR_NOT_AVAILABLE`
instead — and wrote "on this box the defect is not `E_FAIL` at all". Both were right about their
own box. With the engine now naming the HRESULT in the refusal, the Mac archive shows **a bare
`E_FAIL` on all 33 static-read rows**: the 19 `dictis[...]` spellings (`EqualityComparer<int>.
<Default>k__BackingField`, where Windows reads the static and refuses later at `newobj`), the 12
`$exception.Message` rows in the two exception-breakpoint scenarios (`System.SR.
s_usingResourceKeys`, `CORDBG_E_CLASS_NOT_LOADED` on Windows), and `test_nested_3.
nested_static_i` ×2 (a type that is certainly unloaded; `CORDBG_E_CLASS_NOT_LOADED` on Windows).
Every arm-vs-arm verdict is unchanged — `gap` on hexdbg, the oracles func-eval an answer — and
the notes now carry the platform fact. On the platform axis the two same-refusal-point classes
are `expected` (the runtime answers one ICorDebug call differently and the engine says what each
answer licenses; the Watson-buckets reasoning) and `dictis[...]` stays **`gap`**, because on the
Mac hexdbg cannot read a static the Windows runtime hands over and nothing here says why.

**What finding 1 does not establish, and the measurement that would:** whether the `E_FAIL` is
the Unix ICorDebug's or the CoreLib patch's. Every non-Windows box is 10.0.1x (osx 10.0.11,
linux 10.0.12) and the only 10.0.1 box is Windows, so platform and patch are confounded in every
archive we have. **The measurement is a Windows run on a 10.0.11 runtime** (install the runtime
beside 10.0.1, run `nc-evalarraysindexers`, `nc-evaluate` and `nc-exceptionbreakpoint` with the
hexdbg arm, read the HRESULT the refusal names) — or a Mac run on 10.0.1. That is item 16.

**Finding 2 — the ".NET 9 patch axis" recorded on 2026-09-19 was four archives agreeing by
coincidence.** In `stepping`, netcoredbg/net9.0's stack after `await DelayedAsync` is 13 frames
when the continuation runs inline and 5 when it is dispatched to the pool. The 2026-09-19 triage
saw Windows 9.0.19 → 13, macOS 9.0.19 → 13, Linux 9.0.20 → 5, plus an old Linux archive at the
earlier patch → 13, called it the runtime patch, and said the mechanism was not established.
**This Mac, at 9.0.19 unchanged, gave 13 in its 09-14 and 09-18 archives and 5 today**, in a run
where netcoredbg/net10.0 on the same box took the inline shape. Same build, same runtime, same
patch, both shapes: it is the debuggee's scheduling, the race the arm-vs-arm file already records
as `flaky` on two pairings. Recorded `flaky`: 6 new arm-vs-arm entries (netcoredbg/net10.0 vs
net9.0, 12 vs 5), 24 new win-vs-osx platform entries, and **the 48 existing platform entries on
the other two pairings re-noted in place and moved from `expected` to `flaky`**, fingerprints
kept, so they go stale or stay by what the Linux archive shows. What the 2026-09-19 entry did
establish — that this is not a platform difference — still stands, for a different reason.

**The win-vs-osx crossdiff: 58 rows, five classes, green.** `tools/triage_classes_platform_m5.json`
is the table; the fifth class is sharpdbg's thread-naming gap in `threads` showing at
`names[2]` because today's Mac archive caught the 4-thread shape the file records as flaky on
this box, which moves Main's index and leaves the `names[1]` entries for the stale report. To
check the 58 before recording, `tools/triage_coverage.py` now reads `crossdiff` output too (the
section header carries the scenario); that is the one tool change this session.

**A stale report over two archives is not the prune number.** `python -m difftest.stale
captures-win-x64 captures-osx-arm64` says 280; 185 of them are `nc-asyncstepping` and
`nc-nojmcasyncstepping` entries that only a Linux archive matches. Read it after Linux, as
"Resuming on the Mac" says, and not before.

**Finished 2026-09-23 (Mac, morning): the Linux half.** The container run took 25 minutes end to
end with the base image cached (the 35-minute pull the night before was the whole delay).
`captures-linux-arm64`: 38 on one date, CoreLib **10.0.12** still, 37 green, one scenario
re-opened. Both Linux crossdiffs triaged (`tools/triage_classes_linux_m5_*.json`, coverage clean,
100 rows claimed once across the three reports), all three crossdiffs and all three archives
green, `python3 -m difftest.stale` over three platforms: **70 stale, 70 pruned, 0 left**, the
same 16 stale rules left for a person. Negative controls pass. Both Unix zips re-packed (the
09-18 ones kept under dated names). Commit `8e6fbff`; all pushed.

**Finding 1, sharpened by the third box: three platforms, three answers to one static read.**
`GetStaticFieldValue` on `EqualityComparer<int>.<Default>k__BackingField` answers a value on
Windows (10.0.1), `CORDBG_E_CLASS_NOT_LOADED` on Linux (10.0.12), and a bare `E_FAIL` on macOS
(10.0.11). The 2026-09-18 question — whether Linux reached the old "not loaded" sentence through
`E_FAIL` at all — is answered: it did not; **the bare `E_FAIL` is the Mac's alone**, on all 33
rows, and on `test_nested_3` and `System.SR` Linux answers the Windows code. The platform-vs-
patch confound is narrower (10.0.11 and 10.0.12 sit one patch apart and answer different HRESULT
kinds) but not closed, and a new question replaces the old one: **why does Windows have
`EqualityComparer<int>` loaded at that stop and Linux not?** Item 16 stands as the measurement.

**Finding 2, sealed:** Linux at 9.0.20 unchanged took the 13-frame inline shape today after the
5-frame dispatched one on 09-15 and 09-18 — the mirror of the Mac the day before. Two boxes,
each contradicting itself at a fixed patch, in opposite directions. `flaky` on every pairing.

**One tool gap found, not fixed:** `difftest.stale` reads only the arm-vs-arm files, so the
platform files keep entries nothing matches (the 24 re-noted darwin-vs-linux stepping entries,
the 3-thread `threads` entries). For a race that is harmless — they match again when the shapes
flip back — but the platform axis has no prune, and the tool should say so or grow one.

**The container run was stopped on 2026-09-22 at ~22:00 local before the suite started — the
laptop was going to sleep on battery** (kept as the record of why the Linux half was a day late). It had spent 35 minutes pulling the new
`mcr.microsoft.com/dotnet/sdk:10.0` base image (that layer is now in Docker's cache and will not
be pulled again unless the cache is pruned) and was in the rustup layer when it was killed;
`captures-linux-arm64` on disk is still the 2026-09-18 archive, untouched, and must not be diffed
against the two M5 archives. The three commits of this session are pushed. **To resume on the
Mac**: `open -a Docker`, wait for `docker info`, export `~/.dotnet`, then run
`nohup sh -c 'python3 tools/ci_local.py --docker; echo EXIT=$?' > /tmp/docker.log 2>&1 &` from
the repo root (a background shell capped at ten minutes will not survive it) and expect an hour
plus. Then, in this order: verify `captures-linux-arm64` by content (38
directories, all `taken` 2026-09-22, and read the runtime it reports — the base image moved, so
expect a CoreLib newer than 10.0.12, which is a third patch witness on finding 1); `python3
tools/ci_local.py --crossdiff captures-win-x64 captures-linux-arm64` and `... captures-osx-arm64
captures-linux-arm64`, triage per class (expect finding 1's three classes on win-vs-linux with
Linux on the Mac's side by fingerprint or not, the 48 re-noted stepping entries matching or going
stale by which shape Linux took, and nothing on osx-vs-linux for the E_FAIL rows if Linux shares
the Mac's sentence byte for byte as it did on 2026-09-18); then `python3 -m difftest.stale
captures-win-x64 captures-osx-arm64 captures-linux-arm64` — the first line must say three
platforms — read the classes, `--prune`, `python3 tests/test_diffing.py`, commit, push, re-pack
both Unix zips. The container clones the repo only after its image is built, and both commits
above landed while the image was still pulling, so its untriaged report should be real this time —
check the clone's HEAD in the log (`git log -1` is not printed; the report's own untriaged count
is the tell: 0 means it saw the triage).

**Done 2026-09-19 (Windows), fifth sitting: the evaluator-owned heap, decided before any code
(`EVALUATOR.md` §8 question 8, and the resume list's step 7 is the brief).** **Yes, in two
stages, split at "intermediate or result".** The rows were counted rather than asserted: **375**
entries refuse on "the interpreter does not allocate in the debuggee", plus 93 keyed to
`NewString` and 32 to "a string this evaluation built" — the M4 leftover `dict["literal"]`.
Behind the 375 are only 33 distinct expressions. **Stage 1** is every allocation consumed by
further interpretation and is the code to write; **stage 2**, handing a built object back as the
*result*, is a separate decision because it is the only part that changes what a person is
shown. The argument that settled it: stage 1 is **more honest than either oracle**, which answer
these by func-eval and allocate the object *in the program under inspection* — netcoredbg#238 is
that expanding `$exception` mutates the exception. No code was written; `561b5b0` is docs only.

**Done 2026-09-19 (Windows), fourth sitting: M5's LINQ half, and the blocker was two layers
earlier than the design predicted.** `corpus/Linq` exists because in a program that never calls
a LINQ operator `System.Linq.dll` is never loaded and no arm can resolve `Where` at all; it also
computes every expected answer into a local, so the suite checks against a number **the program
produced**. With that in place the wall was not `leave`, not allocation and not the boxed
enumerator — it was **the binder**, refusing before any IL ran: *"The type arguments for method
'System.Linq.Enumerable.Any' cannot be inferred"*, and *"the best extension method overload
requires a receiver of type 'IEnumerable<int>'"* while holding a `List<int>`. Three C# rules
were missing: interfaces in the assignable set (rendered under the type's own arguments),
inference **through a constructed type** (§12.6.3, with a failed inference from one argument no
longer fatal — which is also what lets a lambda contribute nothing until its parameter types are
fixed), and two overload rules (§12.6.4.3's non-generic-beats-generic, which `nums.Max()` needed
to stop being "ambiguous between a method and itself", and §10.7's lambda-to-delegate arity,
read from the delegate's own `Invoke` in metadata rather than from a table of BCL names).

**Three operators answer — `Last` 7, `ElementAt` 9, `Count()` 5, all matching sharpdbg — and
behind the binder is a JIT placeholder.** `Any`, `All`, `Count(pred)`, `First`, `Sum`, `Max` and
`Min` now resolve, enter CoreLib, and stop at
`RuntimeHelpers.GetMethodTable`: in .NET 10 they open with `source.TryGetSpan(...)` and that
fast path bottoms out in a JIT intrinsic. `CLAUDE.md`'s rule already covers it — refuse and say
so, do not reimplement what the JIT would have done — so **the engine is already answering
correctly**. **State the boundary plainly, because nobody predicted it: whether a LINQ operator
is interpretable depends on which CoreLib fast path it happens to take.** `Last`, `ElementAt`
and `Count()` reach `ICollection<T>.Count` or the `IList<T>` indexer; `Any` and `Sum` reach the
span path. Lambdas, allocation, `foreach` and iterators separate none of them.

96 rows, fourteen classes, `triage_coverage.py` clean beforehand. **38 of 38 green** — the suite
gains a scenario — negative controls pass, `cargo test` 197. A new netcoredbg defect came out of
it and is not filed: `nums.Sum()` answers `success:true` with
`{System.Reflection.TargetParameterCountException}` as the *value*, on four expressions with no
lambda in them. And `nc-extensionmethods`' `lists.ElementAt("first")` improved: it now refuses
with C#'s own CS1503 where the inference used to fail.

**Done 2026-09-19 (Windows), third sitting: M5's first half — a lambda the user types is
evaluated without the debuggee running anything.** `list.Find(v => v > 990)` answers **991**,
`Exists` and `TrueForAll` answer **true**, `FindIndex` answers **991**, and **sharpdbg answers
all four identically** — the two arms that can evaluate a lambda agree exactly and reach the
agreement by opposite routes. sharpdbg Roslyn-compiles a helper assembly and loads it **into the
target process**; hexdbg resolves `Predicate<T>::Invoke` to `Resolved::DelegateInvoke`, hands the
delegate back through `Memory::invoke_delegate`, and evaluates the lambda's AST with the element
bound to its parameter. netcoredbg cannot parse a lambda at all. `cargo test` **197** (six new
arena tests), 41 rows triaged in five classes, 37 of 37 green. The account is in
`difftest/README.md`; the design it was built from is item 15.

**Three of the four pieces were cut in M0** — `cil::Delegate` and `Memory::invoke_delegate` have
existed since the skeleton. M5 added `Resolved::DelegateInvoke`, the second token that resolves to
an *operation* rather than a body (after `ArrayAccessor`, and for the same reason), `Value::Lambda`
on the licence `Value::Str` already holds, and `LambdaLeaves`, which puts the parameters in scope
by wrapping the leaf resolver so the chain walk, the binder and the fold are untouched.

**One refusal was fixed before the archive could record it, and it is the item 12 lesson landing
again the next day.** `list.Find(v => v.ToString() == "5")` answered *"The name 'v' does not exist
in the current context"* — true of the frame and false about the user's expression. The first
full re-dump was **stopped and thrown away** to fix it rather than triage a sentence that lies;
it now says `'v'` is the lambda's parameter and that a member of one is not evaluated yet.

**Done 2026-09-19 (Windows), second sitting: item 12 — a static read now names what it was reading, and two
of the three HRESULTs it mapped never licensed the sentence they were given.** The item was
raised on the Mac against a bare `E_FAIL`. Its second half, done first, answered its first
half and widened it: **on this box the defect is not `E_FAIL` at all.** `read_static`
(`eval/memory.rs`) now names the field, its declaring type and its **instantiation**, the way
`read_field` has since item 10, and one re-dump diagnosed all 28 re-opened rows. Measured on
win-x64, CoreLib 10.0.1: `CORDBG_E_CLASS_NOT_LOADED` on 8 rows (`System.SR.s_usingResourceKeys`,
and `nc-evaluate`'s `test_nested_3`), `CORDBG_E_STATIC_VAR_NOT_AVAILABLE` on 16
(`System.IntPtr.Zero` on `nint` ×10, `EqualityComparer<MyInt>.<Default>k__BackingField` ×6),
and **a bare `E_FAIL` on none**. Commit `89ee5c0`; the account is in `difftest/README.md`.

**`System.IntPtr` is the proof, and coreclr is the citation.** The sentence *"the type has not
been loaded by the runtime"* was being said of the type of the value being expanded. What
`CORDBG_E_STATIC_VAR_NOT_AVAILABLE` actually means:
`CordbClass::GetStaticFieldValue2` (`src/coreclr/debug/di/rsclass.cpp`) returns it at **one**
site, when the static's address comes back null, and the comment at that return reads **"type
probably wasn't loaded yet"** — the runtime hedges where this engine did not. `System.IntPtr`
declares exactly one static, `public static readonly nint Zero;`, never written and with no
`.cctor`, so no storage is ever allocated for it. Each arm now names its own HRESULT and says
only what that HRESULT licenses: `CORDBG_E_CLASS_NOT_LOADED` keeps the confident sentence
because it earns it, the other two take item 11's hedge. **Naming the HRESULT in the message
is the part that should not have needed saying** — this diagnosis took a throwaway patch for
exactly the reason the Mac's did, and that is twice.

**The re-triage was the task: 31 rows, five classes**, checked with `tools/triage_coverage.py`
before recording (31 claimed exactly once, none contested, none unclaimed). 37 of 37 green
afterwards, negative controls pass, `cargo test` **191**. **One class was not the cause it was
filed under**: the 10 `Delegate.Target` rows sat under the M2b property-row note, whose three
causes are allocation, a method with no IL body, and an unimplemented opcode — and this is
none of them. `Delegate.GetTarget()` is `return (_methodPtrAux == IntPtr.Zero) ? _target :
null;`, so a single `ldsfld` is the only thing between hexdbg and an answer both oracles pay a
func-eval for. That is item 14 below.

**Do not prune from this box, and the zip travels to the Mac now.**
`python -m difftest.stale captures-win-x64` reports **314** stale entries and the number is a
trap: 49 are the entries this change replaced, and **265 are Mac and Linux entries that have
never matched a Windows archive** (141 `nc-asyncstepping`, 99 `nc-nojmcasyncstepping`, the rest
scattered). All three archives were one engine on 2026-09-18 and that is false again, because
this box moved and the other two did not. `captures-win-x64` is re-dumped whole on the item 12
engine (2026-09-19, one DATE across all 37, which is the check) — **carry its zip to the Mac,
let the Mac re-dump osx and linux on it, and only then prune or crossdiff.**

**Done 2026-09-19 (Mac): the platform axis, all three crossdiffs, green for the first
time.** 344 untriaged rows — osx-vs-linux 25, win-vs-osx 61, win-vs-linux 258 — in eleven
classes. This is the work `NEXT.md` has called "the next platform work" since 2026-09-09,
and it was unblocked by the previous day's prune: a crossdiff between archives of different
engine generations reports engine-version differences as platform differences, and until
2026-09-18 no two of the three archives were the same generation. **Only this box can do
it** — all three archives live here — so a Windows sitting cannot pick it up until zips
travel. Commits `8e0f06b`, `bfc638b`, `d9d5140`.

**Also done first, because nothing would build: the Mac's toolchain.** The 2026-09-18
`SDKROOT` pin is withdrawn — the user updated Xcode on 2026-09-19 and that fixed it
properly (`4c690ed`, and the environment section below). `~/.dotnet` is still required.

**Two of the eleven classes were not platform differences at all, and that is the finding.**
The axis exists to ask whether one arm answers the same on two platforms, and twice the
honest answer was "the question is confounded":

- **The .NET 9 patch axis wearing a platform costume (24 rows, then 24 again).** In
  `stepping` on netcoredbg/net9.0 an await continuation either runs inline on the completing
  thread (13 frames, `ExecutionContext.RunInternal`) or is queued and run from the pool (5
  frames, `RunFromThreadPoolDispatchLoop`). The archives split by **patch**: Windows 9.0.19
  gives 13, macOS 9.0.19 gives 13, Linux 9.0.20 gives 5. Two operating systems on two
  architectures agree at one patch and the only box on another patch is the only one that
  differs. The fourth witness is Linux against itself — `captures-linux-arm64-2026-09-02`,
  before that container moved to 9.0.20, gives the same 13-frame shape. This is the mirror of
  the `Thread.StartCallback` note, which was attributed to the platform *because* Windows and
  macOS are ten CoreLib patches apart and never diverge. **The mechanism is not established
  and the notes say so**: four archives are the evidence, not the runtime's source.
- **The scenario's own per-platform input (6 rows, then 6 again).**
  `nc-srcbreakpointresolve` spells one breakpoint `{"win32": ".../PROGRAM.CS", "default":
  ".../Program.cs"}` and `capture.py::_spelling` picks by `sys.platform`, deliberately,
  because a case-insensitive lookup is a Windows question. The tell is that **the request row
  diverges too** — that row is what the harness sent — and that all three arms show it
  identically.

**Two classes are oracle defects, recorded `gap` and not blessed.** sharpdbg ends a
thread-pool worker's stack with `AsyncIter.Program.Main()` below `[Native to Managed
Transition]`, and `Main` does not run on a pool worker; the third archive reframed the axis
here too, because sharpdbg emits it on **Windows and macOS** and not Linux, so "macOS has one
extra" was really "sharpdbg walks past the native transition on two platforms of three".
netcoredbg and hexdbg show no `Main` anywhere and hexdbg's six frames are identical on all
three boxes. And sharpdbg's thread list carries an extra Windows runtime thread that holds
managed id 1, which is how it names `Main Thread`, so the thread running `Main` reads as
`<No Name>` on Windows — six archives, three platforms, two dates each, say that one is
stable and **not** the flaky thread-count race already recorded for the same scenario.

**One class was new work and needed the overlap taken apart.** In `nc-nojmcasyncstepping` on
sharpdbg, 67 rows carried two causes at the same paths — the M2b mistake waiting to happen.
Comparing frame name lists step by step showed **only `stops[0].steps[1]` is misaligned** and
every other step is frame-for-frame identical. So: 49 rows are sharpdbg's decompiled CoreLib
lines differing between the Windows and Linux builds (the class already measured for macOS
against Linux), and 18 are one step landing in `System.Object..ctor()` on Windows against
`AsyncTaskMethodBuilder.Create` on both Unix boxes with JMC off, which shifts every frame
index below it. **A first glob swept four CoreLib line/column rows from inside that step into
the decompiler note; they were removed and re-recorded under the step-landing note**, because
a line divergence under a shifted frame index is not a decompiler difference.

**What the axis is worth, stated plainly.** Nine of the eleven classes were sentences already
written for another pairing. Entries are fingerprinted per pairing, so **nothing carries over
on its own even when the cause is identical** — that is the cost of the design, and it is the
right cost, because it is also why a real difference cannot hide behind a note written for a
different pair of machines. Three rules (`_stackTrace`, `m_handle`, `_ipForWatsonBuckets`)
existed already and simply carried a `darwin-vs-linux` pair scope. Before choosing rules over
entries for those, the values were checked for stability: `_stackTrace`'s first bytes differ
between this Mac's own 09-14 and 09-18 archives, so a fingerprint would re-open on every dump
and mean nothing.

**hexdbg came out of it well, and that is worth recording.** On every frame-composition class
the engine's own answers are identical on all three platforms — six frames at `asynciter`'s
pool-worker stop on win, osx and linux, where netcoredbg gives 5/5/6 and sharpdbg 8/8/7. The
only hexdbg rows on the whole axis are the 19 `dictis[...]` refusals, which are item 12.


**Done 2026-09-18 (Mac): the prune the last four sessions could not finish, and a new
divergence class that says something it does not know.** All three archives are now the same
engine (`0c5477c`) for the first time: `captures-win-x64` carried in as the item 11 archive,
`captures-osx-arm64` re-dumped here, `captures-linux-arm64` from a clean-clone container run.
**1304 stale entries pruned**, 0 stale entries left, the same **16 stale rules** left for a
person. 37 of 37 green from all three archives afterwards, negative controls pass,
`cargo test` **191** — the Windows number exactly. Commits `2878a10` (the triage) and
`7d0eac3` (the prune).

**Two environment faults on this box, neither of them the code, and both cost time before
anything could run.** They are in the Mac's Claude memory now; they are written here because
the next Mac session will hit them again if the box is not fixed.

- ~~**Nothing links.**~~ **FIXED 2026-09-19 — do not set `SDKROOT` any more.** On 2026-09-18
  `cargo build --release` died in tapi with `unknown architecture arm64e.x1-macos` reading
  `MacOSX27.0.sdk/usr/lib/libSystem.tbd`: the Command Line Tools SDK had been updated to 27.0,
  whose `.tbd` files declare an `arm64e.x1` target, while the `ld` actually invoked was
  Xcode's `ld-1267` (Jun 2026), which did not know that arch string, and that Xcode shipped
  only SDK 26.5. The whole of 2026-09-18's work was done under
  `export SDKROOT=.../MacOSX26.5.sdk`. **The user updated Xcode on 2026-09-19 and that is the
  real fix**: Xcode now ships its own `MacOSX27.0.sdk`, `ld` is **ld-27037.1** (Aug 2026),
  and `xcrun --show-sdk-path` resolves to Xcode's SDK at 27.0. Verified by `cargo clean
  --release` and a full rebuild with no `SDKROOT`: links clean, `cargo test` **191**,
  `basics` and `nc-evalarraysindexers` green live against the relinked binary. **One trap on
  the way**, worth knowing if a toolchain update ever lands mid-session: straight after the
  update every toolchain binary refused with "You have not agreed to the Xcode license
  agreements", and cargo surfaced that only as `linking with 'cc' failed: exit status: 69`.
  No `SDKROOT` helps — the gate is on the compiler driver before any SDK is read — and
  `sudo xcodebuild -license accept` is not something a session can run for the user.
- **The `dotnet` on PATH is the wrong one.** Bare `dotnet` is `/usr/local/share/dotnet`, SDK
  8.0.412 only. Under it `crates/engine/tests/basics.rs` does not fail cleanly — it hangs 60
  seconds and dies with `launch: Timeout("the runtime to start in the debuggee")`, which
  reads like an engine or dbgshim fault. The right one is `~/.dotnet` (SDK 10.0.400, runtime
  10.0.11, the osx pin). **"Resuming on the Mac" only exports it for the difftest step; the
  cargo gate needs it too**, and the step list below now says so.

**A stale corpus made a live test red, and the reason is a line-number shift nobody
intended.** With the environment fixed, `basics.rs` still failed: `total` read `9` where
every archive on all three platforms records `0`. `total` is assigned *on* the `// BREAK:
probe` line (`numbers.Length + names.Count + lookup.Count` = 5+2+2), so the stop had landed
after the assignment. The debuggee on this box was built 14 Sep, before `232fbbd` and
`d552318` touched `Basics/Program.cs` — and **that commit added `using System;` at line 1,
which moved every line in the file down by one.** The breakpoint resolved to source line 48
and the stale PDB mapped it to the next statement. Confirmed in the archives themselves:
`Basics.Program.Probe` is line **47** in both 2026-09-14 archives and **48** in the item 11
one. Rebuilding the corpus fixed it.

**Two things follow, and neither is the rebuild.** First, the appended block's own comment
says it was appended so that "every existing line keeps its number" — the `using System;` on
line 1 broke that guarantee in the same commit that made the promise. The current archives
are self-consistent at the new numbering, so this is a correction to the record, not a change
to make. Second, `crates/engine/tests/basics.rs:24` builds the debuggee `if !dll.is_file()` —
**only when it is absent, never when it is stale.** Today that surfaced as a red test; the
same gap can as easily produce a green run against old IL. It is the corpus-side twin of the
stale-binary trap `CLAUDE.md` already warns about for `target/release/hexdbg.exe`.

**The new divergence class: `dictis[...]`, 19 spellings of one expression, in
`nc-evalarraysindexers`.** The osx re-dump came back 36 of 37. NEXT.md predicted that
scenario would be green and said that **if it was not, the arm had run an older binary** — it
had not, and the prediction was wrong for a better reason. Measured by temporarily making the
refusal name the field, the instantiation and the raw HRESULT, then reverting: evaluating
`dictis[1]` interprets `Dictionary<int,string>.get_Item`, which reaches a read of
`EqualityComparer<int>.<Default>k__BackingField`. `GetStaticFieldValue` answers a bare
**E_FAIL (0x80004005)**, and `values.rs::static_read_error` maps E_FAIL to *"the type has not
been loaded by the runtime"* — **a sentence E_FAIL does not license.** The mapping is
deliberate and documented, because macOS answers a bare E_FAIL for a genuinely unloaded type
where Windows answers `CORDBG_E_CLASS_NOT_LOADED`. Here it misfires.

**What the two other platforms add.** The instantiation handed over is correct
(`EqualityComparer<int>`, not the open generic), so this is **not** the "generic name without
its type arguments" class; the six `dictmims` rows at the same stop take
`EqualityComparer<MyInt>` and a specific CLR HRESULT (0x80131522), which is exactly why those
did not re-open and these 19 did. **linux-arm64 produces byte-identical messages and shares
the entry, so it is not a macOS quirk.** Windows gets further and refuses at `newobj`, which
is the value these entries were keyed to — the fingerprinting doing its job. Recorded as
**`gap`**: a reader wants the element both oracles print, and hexdbg additionally asserts a
type is unloaded when all it has is E_FAIL. `triage_coverage.py`: 19 claimed exactly once, 0
unclaimed, 0 double-claimed. **The note says what was not established and this file does
too**: whether the earlier stop is a Unix-vs-Windows ICorDebug difference or the CoreLib
patch (10.0.1 against 10.0.11 and 10.0.12) — nothing measured here separates them — and
whether linux reaches the sentence through E_FAIL at all, since three HRESULTs map to it and
only the Mac's was read.

**A `--docker` run cannot see uncommitted adjudications, and it looks exactly like a failed
triage.** The container run reported `nc-evalarraysindexers` untriaged after the 19 had been
accepted. `tools/ci_local.py` does `git clone --quiet /src /work` — the clean-clone guarantee
that is the whole point of `--docker` — so it only ever sees committed state. The archive it
wrote is valid and re-diffs green in the working tree. **Commit a triage before the container
run, or read its untriaged report as "not committed yet" rather than "not accepted".**


**Reviewed 2026-09-15 (Windows, evening — superseded by the 2026-09-18 section below, kept
because its findings are what item 8a and item 9 are): M3c read end to end by a second model,
with every gate re-measured on this box — `cargo test` 182, 37 green live, controls pass.
Six findings, all confirmed in the code, none reached by any corpus row yet: item 8a under
"Do these next" has the three small fixes that go before M4 and one rule to settle, item 9's
brief now says that interface dispatch does not exist and `dict["c"]` needs it, and item 8's
account is corrected on one point (struct *receivers* enter as debuggee handles, not as the
copy; the guarantee holds by refusal). **The interrupted M3c re-dump of `captures-win-x64`
was finished 2026-09-17 (Windows): the 11 scenarios still on M3b's captures — `nc-generic`,
the four `nc-nojmc*`, `nc-sizeof`, `nc-srcbreakpointresolve`, `nc-stepping`, `nc-threads`,
`nc-unhandledexception`, `nc-variables` — were re-taken on the M3c binary, all 11 green, and
`captures-win-x64.zip` was re-packed from the whole 37. The directory and the zip on this box
were both uniformly M3c at that point (26 taken 2026-09-15T13:4xZ, 11 taken 2026-09-17T11:4xZ;
no `_meta.json` `taken` is before 12:00Z on 2026-09-15). **ALL OF THIS IS HISTORY AS OF THE
2026-09-18 MAC SESSION**, which is the section above: the item 11 zip travelled, all three
archives are on engine `0c5477c`, and the prune is done. **If you are the Mac: the job under
"Resuming on the Mac" is finished — do not re-run it. Read the 2026-09-18 section above and
then "Do these next".** **If you are Windows: items 8a, 9, 10 and 11 are all done, the
re-dump is finished, and the Mac has since pruned; the next thing is M5 — see "Resuming on
Windows".**

**Done 2026-09-18 (Windows, fourth sitting): item 11 — `may_be_uninitialised` — is built,
and a gate was red before any of it started.** `cargo test` **191**, from 189.

**The gate first, because it was failing and the record said it passed.** Plain `cargo test`
— the gate step 1 of "Resuming on Windows" names — aborted in
`cil`'s `recursion_runs_out_of_frames_rather_than_out_of_the_hosts_stack` with
`STATUS_STACK_OVERFLOW`, taking the test harness process down with it; `cargo test --release`
was 189 green at the same commit. It is not a logic failure and the budget is not wrong.
**Measured, by running that one test under a falling `RUST_MIN_STACK`: 64 interpreter frames
need at most 384 KiB of host stack in release and at most 3 MiB in debug** — about 6 KiB and
about 48 KiB per interpreted frame — and libtest's default thread stack is 2 MiB. So the
release build had room to spare and the debug build did not, and the test whose whole claim
is "the frame budget stops this before the host stack does" was the one thing in the suite
that could not survive being wrong about it. It now runs its body on a thread whose stack
size it names (8 MiB) and records those numbers in a comment. **The engine is unaffected and
that was checked, not assumed**: nothing in `engine` or `hexdbg` sets a thread stack size, so
the controller thread has Rust's 2 MiB default, and 384 KiB is the most `max_frames: 64` can
ask of it.

**Item 11, what it built.** `values::uninitialised_static` is §8 question 3 as a predicate:
a `.cctor` in the declaring type's metadata, **and** storage that reads as null or as all
zero bytes. Both halves are needed — a type with no initializer has nothing to be waiting
on, and a static holding a value the program put there is not in doubt however lazy its type
is. The flag rides on `Variable::may_be_uninitialised`, set for an evaluated expression and
for every static row in the variables tree, which is where §8 said to put it: DAP's
`evaluate` response has no field for it and Phase 4's agent surface does.

**The flag was the smaller half.** What a reader actually meets is the *refusal*. A static
that reads as null is usually indexed or dereferenced next, and the answer was a bare
"Object reference not set to an instance of an object." — a true statement that explains
nothing. Both chain walks now keep the origin of the **root** value and grow that one
message into a sentence naming the static and its declaring type. **It hedges on purpose**:
it says the initializer may not have run *or* the program may hold a default there, and that
nothing in ICorDebug tells the two apart. §8 is explicit that the engine cannot know which
zero this is, so a message that claimed to know would be a confident wrong answer in exactly
the place this engine exists not to give one. A unit test asserts the hedge and asserts the
absence of the three phrasings that would drop it.

**The brief said 35 rows; the work found they live in two evaluators.** 19 of them go
through the Phase 1 chain walk (`eval/mod.rs`) and 16 through the binder
(`eval/binder.rs`), and the only difference between `str[2]` and `str[2 + 2]` is that one
has an operator inside the index. The first patch fixed 19 and the live run said 19
untriaged where the record predicted 35 — **which is the only reason the other evaluator
was found**. A green-looking half-fix was one run away. The note is dropped as soon as a
step replaces the value, and only the first step can be refused for the root's sake: a
field of an uninitialised static's object is a different value.

**Two things found while reading the finished code, both fixed before the archive was
taken.** `reads_as_default` first asked [`peel`] whether the storage was all zeroes, and
`peel` *unboxes*: a static `object` holding a boxed `0` would have read as a default and
been flagged, when the default for that static is null and a boxed zero is a reference the
program put there. It now answers the reference case on the value as handed over and only
falls through to the bytes for a value type. Nothing in the corpus reaches it, which is
exactly why it was worth fixing before it was recorded as correct. Second, the harness's
own **stale-binary warning no longer cries wolf on an integration test**: it compared the
binary against every `.rs` under `hexdbg/crates`, and `crates/*/tests/` is never linked
into the binary, so editing a test made every later scenario print a warning that was not
true — which the third sitting recorded as worth fixing and this one hit again within the
hour. A `#[cfg(test)] mod tests` inside a `src/` file still trips it and cannot be told
apart by path; that is now written down where the check is.

**The re-triage was the task, and it came out exactly as predicted.** 35 rows, one shape,
one class, claimed exactly once by `tools/triage_coverage.py` before anything was accepted.
The verdict is unchanged at `gap` — a reader does expect the element both oracles print, and
the value hexdbg gives is still not it — but the note is now a decision a reader can follow
rather than an omission. **The "and some elsewhere" the brief predicted was one row**, in
`nc-evaluate`: `test_static_class1_t.cl.field_d1`, the same class reached through a field
access rather than an index, and its old note ended by saying the design still had to choose
between running initializers and answering the raw value with a flag. It chose, so that note
is now closed rather than open. The 35 superseded entries are stale and were **not** pruned:
the other two platforms' archives predate this engine, and this repo's prune rule wants the
archive no older than the engine on all three.

**Done 2026-09-18 (Windows, third sitting): item 10 — `SortedList`'s `E_INVALIDARG` — is
diagnosed and fixed, and the diagnosis was not what the hypothesis said.** `cargo test` stays
**189** — the new check is an assertion inside the existing golden test, not a new test.

**The hypothesis in the note was wrong, and saying so is the point of having written it
down.** That note said E_INVALIDARG from `GetFieldValue` "usually means a field read against
a class that does not declare it, which would point at a wrong type or instantiation" — and
flagged it as unconfirmed. It is none of those. **Making the refusal name what it was reading
gave the answer in a single run**, which is why "name the field and the declaring type" was
the recorded first move rather than a fix:

```
reading 'System.String._stringLength' declared by 'System.String' on a 'string' failed:
GetFieldValue failed: E_INVALIDARG (0xADDR)
```

The class and the receiver agree perfectly. **ICorDebug will not read a string's internals
through `GetFieldValue` at all** — a string is an `ICorDebugStringValue`, and `_stringLength`
is not reachable that way. So `String.CompareTo` stopped on its own first line, and that is
the method every `SortedList<string, V>` lookup runs.

**The fix reads the length from the string itself, in UTF-16 code units** — what the CLR's
`Length` counts, and not what a Rust `String::len()` returns. `nc-evalnotenglish` is in the
corpus, so that distinction is not hypothetical. It sits in `read_field` rather than in
`eval::intrinsic` because it is a field read, but it is admitted under that module's rule: a
pure function of a value already in hand.

**Pinned two ways, per the probes lesson.** A golden test asserts `text.Length == 5` on a
*live debuggee* string, and `text.Length` is now on `scenarios/basics.json` so both oracles
score it rather than us asserting it alone. That second half paid immediately: **netcoredbg
cannot resolve `text.Length`** ("The name 'text.Length' does not exist in the current
context") while sharpdbg and hexdbg both answer `5`. That is the recorded ROADMAP §4B finding,
already on record for an *array* local, now measured on a string — and it is a gap on
netcoredbg with a second independent arm agreeing with us.

**`slist["one"]` now joins the class it always belonged to**, the literal-string key: the
comparison wants the address of the characters of a string this evaluation built, and such a
string has characters but no object in the debuggee. Eight opaque rows became one understood
class. 34 of 37 green live, the rest triaged into three classes (the eight above, the four
`text.Length` rows, and one more instance of the recorded non-deterministic thread count,
`flaky`), then 37 green from the dump with nothing untriaged.

**A project rule needs a caveat, because it produced a false negative here.** "Grep the
release binary for a string only the new code has" is the check `NEXT.md` records against a
stale binary. It said the fix was absent when it was present, and the behaviour disagreed
with the grep. Cause: `"_stringLength"` is only ever **compared against**, and rustc compiles
a short `&str` comparison into inline constants rather than storing the literal in the
binary. **The check is sound only for a string the new code *emits*** — a message, a format
string. Every earlier use of it in this project happened to pick an emitted string, which is
why it has worked until now. Behaviour remains the ground truth; a single scenario run answers
it in two minutes.

**Done 2026-09-18 (Windows, second sitting): the archive is whole again, and item 9 — M4,
the indexer expression — is built, measured and triaged. `cargo test` 189, from 186.**

**First, the STOP block below is cleared.** `captures-win-x64` was re-dumped whole on the
item 8a binary: **37 of 37 green, every `_meta.json` on one timestamp** (2026-09-18T05Z),
which is the check that block specifies — all 37 on one date, not the scenario count. The
archive was then re-dumped again on the M4 binary (2026-09-18T06Z) — and again in the third
sitting, so **as of the end of that day it is the item 10 generation** (2026-09-18, 07-08Z).
**SUPERSEDED by the fourth sitting: the directory AND the zip are both the item 11
generation** (2026-09-18, 10:29-11:49Z, all 37 on one date, every capture newer than the
binary that produced it, 37 green with no stale-binary warning in the log). The zip was
re-packed with `--pack`, so for the first time in three milestones the two agree and a copy
of the zip is safe to carry.

**One thing to know about that first re-dump.** Engine sources were edited while it ran, so
from its third scenario on it printed the harness's stale-binary warning. The binary itself
was never rebuilt, so every capture in it came from the same build and the archive is
uniform — but the warning is in the log. It also turned up a real wrinkle in the check
itself: **the warning compares the binary against every `*.rs`, test files included**, and
`cargo test --release` does not relink the exe for a test-only change. So editing a test
makes every later run cry wolf while the binary is genuinely current. Worth fixing, because
this file's own rule is "do not rely on reading the warning". **Fixed 2026-09-18 (fourth
sitting): the check skips `crates/*/tests/`.** A `#[cfg(test)] mod tests` inside a `src/`
file still trips it and cannot be told apart from the code beside it by path.

**M4, what it built.** All of it in one milestone because each piece is the next one's
precondition:

- **Interface dispatch**, which item 9 said did not exist. `interface_target` /
  `implementation_on` / `declares_interface` in `engine/src/eval/memory.rs`, over three new
  `metadata.rs` wrappers (`enum_interface_impls`, `interface_impl_props`,
  `enum_method_impls`) on bindings that were already committed — item 9 was right that no
  `fetch_idl.py` regeneration was needed. **Two passes**: a type whose own `InterfaceImpl`
  rows name the interface first, then the plain most-derived match, because C# maps an
  interface method on the type that *declares* the interface and a `new` method with the
  same name and parameters must not be mistaken for the implementation. Signatures are
  compared as **C# names rendered under the instantiation** — `IComparable<int>::CompareTo(!0)`
  and `Int32::CompareTo(int32)` are never the same bytes and are always the same method —
  which is the use item 9 predicted for `rendered_params`. What the map names is then put
  through the ordinary override walk, so a derived class that overrides an implementing
  method without re-declaring the interface still runs its override.
- **The indexer expression.** `Link::Index` carries the argument *expressions* rather than
  integer literals; `values::element_by_position` answers an array of any rank and a
  positional view and `None` for everything else, and everything else goes to `get_Item`,
  `[DefaultMember]`-aware so `string` reaches `get_Chars`. Phase 1 keeps its literal path
  and hands a non-array receiver over, so `a[0]` on an array did not change route.
- **`int[,]::Get`/`Set`/`Address`** as `Resolved::ArrayAccessor` in the interpreter
  (II.14.2), the pseudo-methods `ints2dim[i, j]` compiles to. Three tests.
- **`is_assignable` from the interface table**, refusing when the walk was *incomplete*
  rather than answering a wrong `false`.
- **Two intrinsics**: `Type.GetTypeFromHandle` (the identity on a `Value::TypeHandle`) and
  `Type.IsValueType` (`Memory::is_value_type`). `Dictionary.FindValue` opens with
  `typeof(TKey).IsValueType`, so every dictionary lookup stopped there without them.

**The result, and it is the one that matters: every indexer value hexdbg now answers is
corroborated by both oracles.** `simpleInt[0]`, `simpleInt[i1 + i4]`, `twoDimInt[1,1]`,
`twoDimInt[i1,i4]`, `indexAsString[1,1]`, `multiArray[i1,i0]`, `grid[1,2]`, `jagged[0][1]`,
`list[999]`, `many[299]` — netcoredbg, sharpdbg and hexdbg agree exactly, value and type.
**564 of the 1,142 entries in `nc-evalarraysindexers` are now stale**: half that file's
recorded gaps no longer describe anything. Do not read all 564 as M4's own — the file also
carried staleness from earlier milestones, and the prune still needs the Mac and Linux
archives beside this one (item 3).

**32 of 37 green live; the other five triaged into twelve classes, one cause and one note
each, then 37 green from the dump with nothing untriaged.** `tools/triage_coverage.py`
reported 111 of 112 claimed exactly once, none claimed twice, and the one left over was a
genuinely separate class (a `set` needing an implicit user-defined conversion). The classes,
short: the unrun `.cctor` reached through an index (35); a literal string key, where the
comparer hashes a string this evaluation built and it has no address (12); the default
comparer for a value-type key, whose creation is an allocation (19); an index of the wrong
type, where hexdbg gives CS1503 and netcoredbg gives `error: 0xADDR` (11, gap on
**netcoredbg**); `SortedList` (8, see below); bodies the runtime provides rather than
compiles (7 + 1); a type never loaded (6); and a throw presented as a refusal (12).

**The survey after, which is the next milestone's brief** (`python
difftest/tools/survey_evaluator_gaps.py --captures captures-win-x64`, read from the M4
archive):

|  | before M4 | after M4 |
|---|---|---|
| M4 indexers | 697 | **8** |
| M3 method calls | 0 | 0 |
| M2 properties | 0 | 0 |
| M1 parser | 420 | 284 |
| stale | — | **810** (198 expressions the engine now answers) |
| renote | — | 392 (answered, divergent for another reason) |

The 8 that are left are one type and two expressions — `SimpleInt`'s `simpleInt[11]` and
`simpleInt[i11]`, which are the throw-presented-as-a-refusal class and not indexer work at
all. **M4's own slice is closed.** The largest remaining is **M1, the parser** — 284 entries
over literals, operators, casts, `?:`, `??`, `?.` and `?[` — and the tool's own note still
applies: M1 is overstated and M3 understated by the same ~168 entries, because a user-defined
`operator +` is a method call and the classifier reads syntax.

**Three findings worth carrying forward.**

1. **`TestTimeOut()`'s recorded cause was wrong and is now corrected**, exactly as item 9
   predicted. The old note called it a func-eval; the real blocker was
   `ArgumentOutOfRangeException.ThrowIfLessThan`'s `constrained.` call on `IComparable<T>`.
   M4 built the table, the guard runs, and it now stops at `Thread.SleepInternal`, which
   has no IL body. That guard pattern is all over .NET 8+ CoreLib.
2. **`slist["one"]` fails with a raw `GetFieldValue failed: E_INVALIDARG` and the cause is
   NOT diagnosed.** Interface dispatch now resolves `IComparable<string>::CompareTo` to
   `String.CompareTo(string)`, the comparison runs into CoreLib's culture path, and a field
   read fails. E_INVALIDARG from `GetFieldValue` usually means a field read with a class
   that does not declare it, but that is a hypothesis and the entry's note says so rather
   than claiming it. **This is the first thing to look at next**, and the refusal should
   name the field and the type rather than only the HRESULT.
3. **`may_be_uninitialised` does not exist in the code.** §8 question 3's settled answer
   promised it on the engine API "where metadata says a `.cctor` exists and the value reads
   as the default"; `grep` finds only a comment. That is why 35 rows answer a bare "Object
   reference not set to an instance of an object." when the truth is "`Program`'s type
   initializer has not run and this evaluator will not force it". The value is right and
   defensible; the message gives a reader nothing to act on (ROADMAP §5).

**A fourth, small and found by re-reading the code rather than by the suite — not fixed,
deliberately.** `values::element_by_position` treats a receiver as positional if it is an
array *or* has a positional view, and only then looks at how many indices there are. So a
multi-index on a positional view — `list[1, 2]` on a `List<T>` — passes the positional test,
falls through to `array_element_at`, fails the array cast, and comes back with the M2-era
sentence "goes through its indexer, a property (get_Item), which is a func-eval and Phase 3".
That sentence is now false: the indexer is implemented, and the right answer is the
overload-resolution one ("no overload takes 2 arguments"). **No corpus row reaches it**, which
is exactly why it is written down here instead of patched in at the end of the session: item
8a's lesson was that a fix made after the verifying run is an unverified fix, however small.
The one-line change is to require a single index before consulting the view.

**The `views` indexer row: do not build it the way the oracles build it.** The recorded note
says "the fix is M4". It is not, quite. Both oracles list an `Item` row whose *value* is
`{System.Reflection.TargetParameterCountException}` — they func-eval `get_Item` with no
argument and show what comes back. Listing the row is defensible; copying that value is not,
and hexdbg cannot produce it without the func-eval it refuses. Left unbuilt and still a gap.

**One prediction here was wrong, kept because the way it was wrong is the lesson.** The
first M4 build refused `Probes.BoxedIsLabelled` with "needs more of the interface table than
this evaluator could read". `System.Int32` carries a dozen *generic* interface rows and the
completeness test marked every `TypeSpec` row a hole, so no primitive ever completed. The
conservative half did its job — it refused rather than answering a wrong `false` — and only
the test was too strict: **a non-generic target can follow a `TypeSpec` row**, because a
non-generic base interface's name is the same under every instantiation. `Probes` now
carries `BoxedIsComparable` as the positive control (`Id<object>(0) is IComparable`, no
allocation, because `new Tag()` would need one), and all three arms answer `true` for it and
`false` for `BoxedIsLabelled`.

**Done 2026-09-18 (Windows): item 8a is verified, and the verification is worth more than
the fixes.** The live suite ran whole, unpiped, on the item 8a binary: **37 of 37 green,
zero untriaged**, `cargo test` 186, and the release binary was checked to *contain* item
8a's strings rather than assumed current (`grep -c "needs the interface table"
target/release/hexdbg.exe`), because a stale-binary green is the one failure this harness
cannot catch by itself. **But that green was vacuous, and the commit had said so**: the
`Probes` class item 8a appended to `corpus/Basics` is read by `engine/tests/basics.rs` and
by **no scenario**, so none of the four changes was on any captured path. Not one of the
classes predicted below moved — zero occurrences of `threw System.NullReferenceException`,
`threw System.DivideByZeroException` or `needs the interface table` in the whole run log.
The prediction was wrong and the commit message was right; **do not re-derive that.**

**So the probes were put on a scenario, which is what actually verified item 8a.**
`scenarios/basics.json` asks four more expressions — `Probes.ZeroThroughObjectHasValue`,
`Probes.BoxedIsLabelled`, `Probes.ZeroColourIsNone`, `Probes.FiveAsLong` — and the oracles
answer them by func-eval, which is exactly the independent evidence the fixes lacked:

| probe | netcoredbg net10/net9 | sharpdbg | hexdbg |
|---|---|---|---|
| `ZeroThroughObjectHasValue` | `true` | `true` | **`true`** — agrees |
| `ZeroColourIsNone` | `true` | `true` | **`true`** — agrees |
| `FiveAsLong` | `{System.InvalidCastException}` | `error: Evaluation threw …` | raises, *as a refusal* |
| `BoxedIsLabelled` | `false` | `false` | refuses |

**Two of the four fixes are now corroborated by two independent oracles** rather than by our
own test alone: the `Nullable<T>` unbox (which answered `HasValue == false` before, a wrong
value) and the enum zero. **A third is corroborated on the answer and divergent on the
shape**: all three implementations agree `(long)(object)5` raises InvalidCastException, so
III.4.32 exactness is confirmed, and what differs is only how a throw is *presented*.

**One finding came out of it, and it is the one to carry forward.** hexdbg reports a *throw*
as `success: false` with a reason — its **refusal** shape. EVALUATOR.md §8 q4's settled rule
is that a refusal is `success: false` and a throw follows vsdbg (`success: true`, the
exception, `presentationHint.attributes ["failedEvaluation"]`). **Item 8a settled that rule
inside the interpreter and never carried it out to the DAP surface**, which still renders
every interpreter error as a refusal. This is the `sinull[0]` observation in §8 q4 with a
corpus row behind it for the first time. It is its own item — the response shape is a
session change that re-opens every recorded throw, not evaluator work — and it is recorded
as a `gap` on hexdbg in `scenarios/adjudications/basics.json`.

**Ten new entries, three classes, one note each**, all `gap`, all fingerprinted so they
re-open by themselves: `FiveAsLong` under the hexdbg pairing (the throw-as-refusal finding
above, 4), `FiveAsLong` under the sharpdbg pairing (the recorded 52-entry "an expression
that throws" class from `nc-evaluate`, reached by a second row, 2), and `BoxedIsLabelled`
under the hexdbg pairing (the interface refusal, 4). **`BoxedIsLabelled` is the over-reach
the note below warned to watch for, and it is real**: `Id<object>(0) is ILabelled` is
`false`, both oracles say so, and hexdbg refuses. The refusal is still right — the same line
answers `false` for a type that *does* implement the interface — so it stays a `gap` until
M4's interface table (item 9), not something to undo.

**CLEARED 2026-09-18 (Windows, second sitting) — the archive is whole again, twice over.**
The block that stood here said `captures-win-x64` was a mixed archive, 17 scenarios on the
item 8a binary and 20 still older, and that finishing it was step 1. It was finished: all 37
re-run, all green, every `_meta.json` on 2026-09-18T05Z. It has been re-dumped twice since,
and **as of the third sitting it is the item 10 generation** (2026-09-18, 07-08Z). **The check
is the one that block named and it is worth repeating: a finished re-dump has all 37
`_meta.json` `taken` values on one DATE. That is the check, not the scenario count — and not
the hour either, because a full run takes long enough to straddle an hour boundary, which is
exactly what this one did.**

```
python -c "import json,glob,collections; print(collections.Counter(json.load(open(f))['taken'][:10] for f in glob.glob('captures-win-x64/*/_meta.json')))"
```

**`captures-win-x64.zip` is still the M3c archive** — two generations behind the directory
now. Nothing needs it on this box; re-pack it from the directory before carrying it anywhere
or before rebuilding the directory from it.

**And the lesson that block cost twice: do not edit engine sources while a dump is running.**
It does not corrupt the captures — the binary is only replaced by a build — but it makes the
harness print its stale-binary warning for every scenario after the first edit, which buries
the one case where that warning is real.

**The work of this session is UNCOMMITTED** — `NEXT.md`, `hexdbg/EVALUATOR.md`,
`difftest/scenarios/basics.json` (four probe expressions, purely additive) and
`difftest/scenarios/adjudications/basics.json` (ten new entries, +80 lines / −0). All of it
is verified: the live suite is green, `basics` was re-confirmed green live after triage, and
`cargo test` is 186. Nothing here is waiting on the archive; the archive is the only loose
end.

**The prediction that was wrong, kept because it says what to watch for.** These were the
classes item 8a expected to move, and none did, because no captured row reaches them:
- Refusals about a null dereference becoming `the getter threw System.NullReferenceException`
  and `division by zero` becoming `the evaluation threw System.DivideByZeroException`.
  Entries fingerprinted on the old sentences would re-open by design. **None exists** — no
  corpus row reaches a null dereference or a division by zero *through the interpreter*.
- A getter with `x is IFoo` refusing where it silently answered false: only the new probe
  reaches one.
- An enum's zero comparing equal to a live enum value: only the new probe reaches one.

**If you are Windows: item 9 — M4, the indexer expression. Prep already done this session:**
`EnumInterfaceImpls`, `GetInterfaceImplProps` and `EnumMethodImpls` are **already in the
committed `bindings.rs`**, so the interface table needs no `fetch_idl.py` regeneration —
only the metadata wrapper and a signature comparison made under the instantiation, for which
`rendered_params` (`engine/src/eval/memory.rs`, by C# name rather than by signature bytes,
built for `member_ref`) is the tool that already exists.

**Done 2026-09-15 (Windows, day): Phase 3's M3c — the struct copy. `cargo test` 182,
from 171; all 37 green. `Lazy<T>.Mode` closed (renders `null`); five gap classes across
`nc-evaluate`, `views`, `generics`.** `Value::Struct`
is a metadata-built field map the interpreter owns, and the frames became an explicit stack
so a struct getter's `this` — a pointer into its caller's frame — is followed across frames;
the value-type opcodes came with it (`initobj`, `newobj` on a struct ctor, `ldind`/`stind`,
`box`/`unbox`, `constrained.`, `conv.ovf`, and more). Engine feeds real struct data through
`to_stack` and reads `decimal` and null-`Nullable<T>` back; `op_Addition` is an intrinsic.
**The five payoff rows all run now and four stay `gap`** — `Calc1(1.0M)` is `1.0` because
`decimal.One` is an uninitialised static (§8 q3, arithmetic correct); `Min`/`ValueRef`
return a struct-with-children/byref no synthetic can spell. **A stack-overflow crash on the
`decimal` ctor (deep CoreLib generic math) was found and contained** by a depth guard that
refuses a runaway value walk rather than aborting the process. Item 8 has the full account.
**If you are Windows: item 9 under "Do these next" — the indexer *expression*, the rest of
M4, which the copy unblocks but does not build.** Two dirty working files carry more than the
commit if this is a fresh session: none — everything is committed.

**Done 2026-09-15 (Windows): Phase 3's M3b — everything generic. 37 of 37 green
after 264 divergences triaged into 20 classes
(`difftest/tools/triage_classes_m3b.json`); `cargo test` 171, from 166.** The paragraphs
below the Mac note say what it found. **If you are the Mac: the job is the M3b re-dump and
prune, "Resuming on the Mac", and this time the Windows zip travels** — `captures-win-x64`
on this box was re-taken on the M3b engine and packed. **If you are Windows: M3c is done;
item 9.**

**The Mac's job before that was done (2026-09-15 morning): all three archives re-dumped
on the M3a engine, 822 stale entries pruned, 0 stale left, 16 stale rules for a person,
and one harness gap closed on the way** — the container's sharpdbg was never pinned; see
"Resuming on the Mac". M3b has since made a new set of entries stale on this box, and the
standing rule has not changed: none of them can be pruned from one platform's view.
**Two fetch steps on a fresh clone before anything else**: `python tools/get_runtime_src.py`
(39 MB, needs `git`) and `python tools/fetch_idl.py`. Nothing is built from either;
`bindings.rs` is committed already regenerated.

**What M3b is.** An instantiation from each of §8 question 2's three sources — the
receiver's own type, the type arguments the user wrote (`test2<MY>(my)`,
`TestGeneric<int, string>.static_i1`, `TestNested<int,string>.Nested<char,bool>.
static_test1('a')`), and inference of the narrow kind — and the tokens that carry one:
`MethodSpec`, `TypeSpec`, and the TypeSpec-parented `MemberRef` C# spells *every* member
of a generic type with, its own included. `eval/instantiate.rs` builds the types;
`Memory::resolve` takes the frame's instantiation; `Resolved::Instantiated` carries a
callee's; `virtual_target` hands back the override's, because `Box<int>.ToString()` runs
under the receiver's arguments. Getters on generic types run, in expressions and as rows.
Extension methods are a scan of every `[Extension]` type in every loaded module.
`Object.ToString()` on a generic type answers with `Type.ToString()`'s spelling.
`Array.Length` is an intrinsic. `newarr` is refused as an allocation, in `newobj`'s words.
`hexdbg/EVALUATOR.md`'s M3b entry has the full account.

**The number that says what it was worth.** `nc-generic` went from 261 refusals to
103 agreements out of 143 expressions, and what is left in it is two classes
recorded against netcoredbg: its `error: 0xADDR` where hexdbg says C#'s CS1503, and two
calls it refuses that are valid C# (`char` converts to `int`; a null member of a null is a
throw, not a missing name).

**Three wrong answers found and fixed before triage, and none of them was a generics
bug.** `linked.head.Previous` read as an object where the program has null — the getter
compares `this == list.head`, and two interpreter handles to the same object compared
unequal; handles are keyed by object address now. A `Lazy<int>` row refused with
`fe-prefixed (0xADDR)`, an unnamed opcode whose byte the normaliser masked; it was
`volatile.`, every `FE`-prefixed opcode is named now, and three of the four rows agree.
And a static read through the `TestGeneric<int, string>` this engine builds came back
typed `VALUETYPE` of `System.Int32` rather than `I4` — the runtime's debugger side does
that for any type built by `GetParameterizedType`, which is the only way the API offers
to spell `int` — so it rendered `{int}` and refused a `set` as a struct; the value layer
recognises a primitive by its class now. One more was caught by a probe and never
reached a run: the enum-to-integer mapping the interpreter's stack needs must not reach
the renderer.

**One pre-existing hole the generic rows made visible, closed — and closing it opened a
worse one, caught by the same run.** Expanding a property row re-read it by *field* name
only, so `linked.First`'s children were one `<error>` row; M2b's rows on non-generic types
had the same hole. The session falls back to the getter for a read now. The first build
let that fallback serve `setVariable` too, and a set on a get-only property row answered
`5002` — the getter's value — where it must refuse; worse, a set through a value a getter
*returned* would have written the field it happened to read. A write target resolves as a
field only now, on the tree path and the expression path (`eval::evaluate_target`), and a
property there is refused by what it is.

**The archive on this box.** `captures-win-x64` is M3b's: a full run on the engine with
every fix above but the write-target one, then `basics`, `views`, `nc-generic` and
`nc-variables` — the four scenarios that perform sets, which is the only thing that fix
changes — re-taken on the final binary. Every `_meta.json` says 2026-09-15. **872 entries
read stale from this box**, not pruned, same rule as always: the osx and linux archives
are M3a's, and a prune from one platform's view deletes the other platform's judgements.

**Deferred, with the number attached: `Value::Struct`.** The brief listed it as M3b's
third piece. Measured against the corpus it closes one expression, `mcTest3.Calc1(1.0M)`,
and that one also needs `Decimal.op_Addition` answered in-process because `DecCalc` is
unsafe pointer code. It is item 8's first half now, with `ref T` returns and `initobj`
on a `Nullable<T>` local, which the new generic rows in `views` and `members` measure.

**And the pin will warn at you, correctly.** `tools/runtime_pin.py` is pinned to the runtime
*this* box runs, 10.0.1, and you run 10.0.11. That warning is the tool working: the source
it fetched is not the CoreLib your debuggee executes. Use `--version 10.0.11` to read yours,
which lands in its own directory so the two can never be confused. **Do not bump the shared
pin to make the warning go away** — it governs `fetch_idl.py` and therefore `bindings.rs`,
and bumping it on the Mac would regenerate those against a runtime Windows does not run.
Aligning the three boxes' patches is the real fix and has never been done.

**Done 2026-09-14 (Windows, second sitting): resume item 6 — the two reference
sources, and the pin discipline gap found while checking it. No engine change; `cargo test`
166, unchanged. Item 6 itself has the detail, including what the pin caught.**

Three tools, one pin. `tools/runtime_pin.py` pins `dotnet/runtime` to the runtime the
debuggee actually runs (10.0.1, `v10.0.1`, `138d5fe8`), and both fetchers read it.
`tools/get_runtime_src.py` gives us CoreLib and `coreclr/debug` to *grep* — the
`RuntimeHelpers.GetMethodTable` placeholder that cost fifteen minutes of instrumenting the
engine is now one line, `[Intrinsic] ... => GetMethodTable(obj)`, an infinitely recursive
body the JIT replaces. `tools/lowering-oracle/` asks the C# compiler what a construct
*lowers to*, which is the first oracle here that says what to build rather than scoring what
was built. **And pinning `fetch_idl.py` immediately caught that `bindings.rs` had been
generated from a `main` ahead of the shipped runtime** — harmless, because nothing used the
interfaces that moved, but harmless by luck.

**Done 2026-09-14 (Windows): Phase 3's M3a — method calls, the binder half. 37 of
37 green after 247 divergences triaged into 22 classes; `cargo test` 166, from 156.**

**What it is.** A call is bound to a method by name and argument list and run through the
same interpreter M2 built — with no func-eval, no allocation and no `.cctor` forced, exactly
as M2 set out. `mcTest3.Calc2(1, 2, 3)` is `123`, `mcTest3.Calc2(4, 5, 6.0f)` is `456`,
`TestCallParentOverride.GetNumber()` is `11` through the override, `intToString.ToString()`
is `"-7"`, and `Shapes.Person.Full` — the boundary M2b recorded as unreachable by adding
opcodes — is `"Ada Lovelace"`.

**The brief named three blockers and one decision. All four are answered.** Cross-assembly
`MemberRef` tokens resolve, by name and *rendered* signature rather than by signature bytes,
because a blob's tokens are scoped to the module holding it and rendering is the only
vocabulary two modules share. `MethodSpec` and the instantiation built from a receiver's
`ICorDebugType` are M3b, each refused by name. And the decision — the intrinsic story — is
made and written down in `crates/engine/src/eval/intrinsic.rs`.

**The intrinsic rule, so the list cannot become a second CoreLib.** `Memory::intrinsic` is
asked before `Memory::method_body` and after virtual dispatch. A method may be answered in
our process only if its result is a pure function of values already in hand, fixed by the
language or by a documented BCL contract that does not vary with program state. Three
families are in — `ToString()` on a primitive, `String.Concat` of strings, `Object.ToString()`
naming the runtime type — and what is out is listed with the reason.

**`ToString()` is not the value column's rendering, and assuming it was would have been the
plausible wrong answer.** `bool.ToString()` is `"True"` where the value column shows `true`;
`char.ToString()` is `"c"` where the column shows `99 'c'`. `float` and `double` agree, and
for a stated reason rather than by luck.

**The finding worth keeping is a CoreLib body that is not a program.**
`RuntimeHelpers.GetMethodTable(object)` is `return GetMethodTable(obj);` — the runtime
replaces it when it compiles the method — and `Object.GetType()` reaches it. **So the IL
`ICorDebugFunction::GetILCode` hands back is not the IL that runs**, and interpreting it
recursed until the frame budget stopped it and reported only `ran out of call frames`: the
budget did its job and its message named nothing. A call whose target is the frame's own
method with the frame's own arguments is refused by name now — same method, same arguments,
nothing in between that could have changed anything, so it is exact rather than a heuristic.
**This is a boundary on interpreting CoreLib at all**, not one method's quirk, and M5's LINQ
bodies or M6's `[DebuggerTypeProxy]` constructors may well hit another.

**And one measurement that is the milestone's argument from a new direction.** netcoredbg
answers `TestVoidReturn()` — whose body is a `Console.WriteLine` — with "Expression has been
evaluated and has no value". hexdbg refuses it, saying `System.Console` is not loaded in the
debuggee, and **that sentence was checked rather than assumed**: at that stop the process has
three modules, `System.Private.CoreLib`, `VSCodeTestEvaluate` and `System.Runtime`. Answering
the watch expression means loading an assembly into the debuggee *and* writing to its stdout.
netcoredbg#238 is a debugger mutating the object it was asked about; this is the same family
one level further out.

**The defect that mattered most was a wrong answer, not a refusal.** The first binder
answered `this.Calc1()` with `15`, and C# forbids it (CS0176: `Calc1` is static on
`test_this_t`); netcoredbg refuses it and we did not. The distinction the check needs is not
"is there a receiver" but "did the user *write* one" — a bare `Calc1()` inside an instance
method has `this` to hand and is still a static call. It was caught by looking at the
expressions where hexdbg *succeeded* and netcoredbg failed, which is a direction the diff
makes easy to read and easy to skip.

**Three more, each found by the suite.** A primitive receiver has no class to dispatch on
(`GetClass` on an `int`'s type fails with `CORDBG_E_CLASS_NOT_LOADED`, and that is twelve
expressions in one scenario) — but a `string` is not one of those, and routing it with them
cost `s.WordCount(...)` its "no such method" message. A base type is nearly always in
another assembly, and stopping the hierarchy walk at a TypeRef made `ToString()` report that
a type has no `ToString`. And a bare call resolves in the *enclosing* scopes: an async
method's frame belongs to `Program.<FuncAsync>d__6`, so looking only at the frame's own class
reported that `test_funct1()` does not exist, naming a type the user has never seen.

**Two message defects of our own, both caught by this milestone's own triage.** `Value::Str`
put a Rust enum name in a user's watch window — "reading a field of a Str on the stack" —
which is *M2a's* defect reappearing in a type added by the milestone that recorded it;
`ValueKind::describe` exists now and its test asserts the `Debug` form is absent rather than
that the readable form is present. And "no overload for 'X' takes arguments of these types"
is true and useless, so it is C#'s CS1503 now, naming which argument failed and both types.

**The survey says what the milestone was worth, and it is the number to hand M3b.** The M3
evaluator class went from **717 entries to 261**, so M3a closed 456 — and what is left is
**exactly the generic slice**: 60 expressions, every one carrying type arguments or declared
by a generic type. `stale` went from 32 to **324** and `renote` from 2 to 166, which is the
re-triage list this milestone created rather than a backlog.

**Not pruned, deliberately, and the number is larger than it looks.** 1,082 entries read
stale from this box, against 546 after M2b. Most of the growth is M3a's own — the Phase 1
"method calls are Phase 3" notes that have correctly gone stale — but the standing rule has
not changed and neither has the reason: **prune only what no platform's archive matches**,
the osx and linux archives are older than this engine, and a large block of those entries
are the Mac's `linux-arm64` platform-axis judgements that cannot match a win-x64 run by
construction. Pruning against this archive alone would delete them. The prune is the Mac's
job, after it re-dumps.

**A process failure worth recording, because the harness caught it and a person would not
have.** A source file was edited *while a dump was in flight* — not built, only edited — and
`difftest`'s staleness warning fired mid-run and was **captured into a recorded value**,
where it surfaced in triage as a divergence in `nc-nojmcexceptionbreakpoint`. No captures
were mixed, because nothing was built. But the rule already in this file — do not build
while a dump is in flight — has a second half: **do not edit either.** That run was
discarded and re-taken.

**Done 2026-09-13 (Windows, evening, LATEST): Phase 3's M2b — properties at expansion
paths, the larger half of M2. 37 of 37 green after 1,301 divergences triaged into thirteen
classes; `cargo test` 156, from 154.**

**What it is.** M2a changed what an *expression* answers and touched no tree. M2b puts a
property row on every object that has one — which moves `namedVariables` counts and child
lists across the whole corpus at once, which is why the two were separated and why this one
cost 1,301 triage items where M2a cost four.

**The trade it makes is the whole point, and `System.Exception` states it in one table.**
Both arms now list the same eleven property rows. hexdbg answers six — `Message`,
`HResult`, `InnerException`, `HelpLink`, `HasBeenThrown`, `SerializationWatsonBuckets` — by
interpreting the IL, and **agrees with netcoredbg on every one**. It refuses the other five,
by name, with the reason. netcoredbg answers all eleven by func-eval, and its own capture
records what that cost: `_source` holding `"VSCodeTestExceptionBreakpoint"`, `_data` holding
a freshly allocated `ListDictionaryInternal`, `_exceptionMethod` holding a
`RuntimeMethodInfo` — all three `null` on hexdbg, because they are null in the program.
**Expanding `Data` in netcoredbg's tree shows the `head`/`version`/`count` of an object that
did not exist until the debugger asked.**

**And the mutation accumulates across stops, which is new evidence for netcoredbg#238.** In
`graphs`, netcoredbg's own tree shows `_source` null and `Source` as `"Graphs"`, because the
field row serialises before the property row that writes it. In `nc-exceptionbreakpoint`,
where the suite stops repeatedly on the same exception, `_source` already reads the written
value when the field is captured — the write from an earlier stop is still there. A debugger
doing this does not merely report a computed value; it leaves the object changed for
everything that looks at it afterwards, the user included.

**`Message` is the row worth understanding**, because it is the argument for an interpreter
in one line. Its getter is `_message ?? <build a string>`. Interpreting it takes the branch
the program itself would take, so the allocation on the far side of the `??` never happens.
A func-eval cannot make that distinction — it runs whatever the method does.

**Three defects, every one found by the suite rather than by reading the code.** A
`[DebuggerBrowsable(Never)]` property came back after being correctly hidden — the field
walk drops a `Never` auto-property's backing field, which leaves its name out of the
"already shown" set, which then let the property walk list it; the attribute was honoured
and the member appeared anyway. Two rows shared the name `HasSingleTarget`, which
`MulticastDelegate` and `Delegate` both declare; the base one is qualified now. And
**`cgt.un` on two object references is the CLR's `!=`** (III.4.3) — what C# emits for every
`x != null` on a reference type — which we were refusing, stopping four of
`System.Exception`'s getters before they reached anything.

**Auto-properties dedupe toward the field, and it is a deliberate choice against matching
the oracle.** netcoredbg hides an auto-property's backing field and lists the property;
hexdbg lists the field, which `display_field_name` already renames to the property's name,
and lists only properties with no field. The field row is a live `ICorDebugValue` that
expands and that `setVariable` can write through; a row computed by running `get_X` is a
synthetic that can do neither. Same members, same values, different order — recorded
`expected` rather than chased.

**One thing deliberately not fixed, with the cause found.** hexdbg shows no `Static members`
node on `System.Exception` where netcoredbg does, and the two members netcoredbg puts there
(`EXCEPTION_COMPLUS`, `InnerExceptionPrefix`) are **`const`**. hexdbg skips `fdLiteral`
because a const has no storage in the running program. Both readings are defensible, it is
pre-existing rather than M2b's, and it is left for a person rather than settled inside
another milestone.

**A triage lesson worth more than the milestone.** 1,301 sounds like a wall and was nine
causes; the largest, 963 entries, is one sentence. But the check that mattered was the one
that nearly did not happen: a glob on `*.namedVariables` with hexdbg absent would have swept
**89 entries of two unrelated causes** into the refusal note. Verifying that the three path
shapes named the *same rows* — before accepting, not after — is what caught it. A glob that
matches too much blinds the harness and comes back green.

**Not pruned, deliberately.** 546 entries read stale from this box, against 330 after M2a.
The M2b ones are the old "hexdbg Phase 1 expands an object to its instance fields only: no
properties" notes, which is the right thing to have gone stale. But **250 of the 546 are
still the Mac's `linux-arm64` platform-axis judgements**, which cannot match a win-x64 run
by construction, and the osx and linux archives are older than the engine again. Same rule,
same reason: the prune is the Mac's job, after it re-dumps.

**Done 2026-09-13 (Windows, evening, LATEST): Phase 3's M2a — properties in the evaluator,
answered by interpreting the getter. The first debuggee IL this engine has ever run, and it
runs with no func-eval, no allocation and no `.cctor` forced. 37 of 37 scenarios green,
zero untriaged; `cargo test` 154, from 145. The M2 evaluator class is measured at 0, from
32.**

**What makes it a milestone is what does not happen.** `DebuggeeMemory::call_out` — the one
door through which a real `ICorDebugEval` could enter — **refuses**, and names the method it
would have had to run. So "reading this property had no effect on the debuggee" is a
property of the code rather than a sentence in a comment, and netcoredbg#238 (expanding an
exception runs its lazy getters and changes the object being looked at) is unreachable here
by construction rather than avoided by care.

**Three pieces.** `crates/cil` learned to run a second body — `call`/`callvirt` push a real
frame, the argument count comes from the callee's own `Body::arguments` rather than from a
signature this crate parsed, and `Memory::virtual_target` is new because only the
implementation can see a receiver's runtime type. `crates/engine/src/eval/memory.rs` is
`cil::Memory` over ICorDebug. `crates/engine/src/eval/getter.rs` finds the property and runs
it, wired into all three of the chain walk's lookup points.

**The field is still tried first, and that ordering is load-bearing** exactly as M1b's was.
An auto-property's backing field *is* its storage, and reading it hands back a live value
that expands; interpreting `get_Amount` instead would answer the same number as a synthetic
and silently cost the expansion. Only a member the value layer cannot reach reaches the
getter. **The getter itself comes from the Property table, never from the name `get_X`** —
the two agree for everything C# emits, which is exactly why taking the name would be
trusting a convention over metadata.

**Two refusals rather than guesses, both straight out of section 8.** A generic type's getter
is not run at all (question 2: an instantiation is *required*, never defaulted; a body run
under the wrong one reads the wrong field offsets and answers confidently). And a `stfld`
from interpreted code is refused outright — so question 1's guarantee holds today by the
write refusal rather than by the struct copy it describes. The copy arrives with
`Value::Struct`, which M3 needs anyway. **Do not read the current behaviour as the answer to
question 1**; it is a narrower thing that lands in the same place.

**The diff's most useful finding is that the property was never the disagreement.**
`static_i_p_parent` and `static_i_p_child` — constant getters — now *agree* with netcoredbg.
`static_property_i2` does not, and it is section 8 question 3 one level deeper: the getter is
`get { return static_field_i1 + 2; }`, and at that same stop `static_field_i1` itself reads
`0` on hexdbg against netcoredbg's `5`, under a note already 35 entries long. hexdbg's `2`
is `0 + 2` — the arithmetic is right and every input to it is the storage as the program has
it — where netcoredbg's `7` is `5 + 2` after forcing the initializer. Recorded `gap`, the
same verdict the `static_field_i1` class carries, for the same reason. The fix is question
3's `may_be_uninitialised`, not a change to the getter.

**And one boundary that is a rule, not missing coverage.** `Shapes.Person.Full` is an
interpolated string, and its getter *builds* one: `ldstr`, two getter calls, `String.Concat`.
**Adding opcodes will never reach it**, because `String.Concat` allocates a `System.String`
in the debuggee and the interpreter does not allocate. The way out is an intrinsic —
concatenate in our own process and answer a synthetic string, which is what the fold already
does for `"test" + ""` and what `Resolved::String` was shaped for. Worth knowing before
someone spends a session adding opcodes to close it.

**A defect of its own making, and the suite is what caught it.** The first refusal for that
property named a Rust `Debug` of a decoded instruction — `LdStr(Token(1879048261)) at
IL_0006` — in a user's watch window. That is the shape of failure `difftest/README.md`
records as the worst one a debugger can hand an agent, and it was introduced *while building
the thing whose whole argument is that its refusals are readable*. `Instr::mnemonic()` exists
now and two tests pin it; one of them asserts the `Debug` form is **absent** rather than that
the mnemonic is present, because the next such leak will be a different opcode.

**One process failure worth recording, because it came back green.** The first full dump was
started and then the release binary was rebuilt *while it ran*, which would have left an
archive with some scenarios captured on one engine and some on another — a mixed generation,
which is the failure mode this harness cannot catch by itself. It was killed and re-run on a
settled binary. The rule this file already carries for `cargo build --release` has a second
half: **do not build at all while a dump is in flight.**

**`threads` churns, and it cost two triages in one session to see it.** `names[1]` and
`names[2]` both came up untriaged, at different values, in runs an hour apart. The cause is
already recorded as `flaky`: the runtime sometimes has one extra unnamed managed thread
alive, so an arm reports 4 rather than 3 and every later index shifts. In one set of three
runs sharpdbg had the extra thread and netcoredbg did not; in the next, both did. **The first
reading of `names[2]` was that sharpdbg loses the worker's name, and that is false** —
dumping all four arms showed `worker-named` present in sharpdbg's list at index 3. Re-running
is what caught it, the same way it caught the `threads` count on the Mac.

**Not pruned, deliberately, and this one has a second reason.** 330 entries read stale from
this box, but only ~61 are M2a's (`nc-evaluate` 32, `nc-variables` 24, `shapes` 5). **250 of
the rest are the Mac's own `linux-arm64` platform-axis judgements from yesterday**, which
name `.frames` paths a win-x64 run does not have and *cannot* match here by construction.
Pruning against this archive alone would delete the work that session did. The rule already
in this file — prune only what no platform's archive matches — is exactly what protects them,
and the osx and linux archives are now older than the engine again, so the precondition is
not met either. **The prune is the Mac's job, after it re-dumps on M2a.**

**Done 2026-09-13 (Mac, evening, LATEST): the three-platform prune. All three archives
re-dumped onto the post-M1b engine, 825 stale adjudications deleted, and the suite green
on every platform afterwards.**

**Then, the same evening: the `osx-arm64` vs `linux-aarch64` half of the platform axis
was triaged — 119 divergences, 9 pairings, six causes, and that pair is now green.** The
axis had never been triaged at all. The other two pairs are deliberately untouched and
still read 40 (win vs osx) and 202 (win vs linux); the judgements are scoped to the
darwin-vs-linux pairing and were checked not to have moved those counts.

**Three of the six causes are one finding: Linux surfaces stack frames the macOS walk
elides.** Every `.frames` count divergence under `netcoredbg/net10.0` — across `asynciter`,
`nc-asynclambdaevaluate`, `nc-asyncstepping`, `nc-nojmcasyncstepping`, `nc-unhandledexception`
and `stepping` — is one extra outermost frame, `System.Threading.Thread.StartCallback()`, on
a pool worker. Two stacks in `nc-asyncstepping` carry a second, `Task.ExecuteWithThreadLocal()`,
and the four `frames[*].name` divergences in that class are just the index shift it causes:
the same frames renumbered, not different frames.

**Platform and patch were separated by evidence, not asserted.** The three boxes are on
three different .NET patches — win `10.0.1`, osx `10.0.11`, linux `10.0.12` — so every
pairing confounds the two axes, which is the trap `crossdiff.py`'s own docstring records
from the first time it bit. The natural experiment settles it: win and osx are **ten
patches apart and show zero frame-count divergence** in these scenarios, while linux at one
patch from osx shows the extra frame in all of them. Frames are the platform. **Line
numbers are not**: `nc-nojmcasyncstepping` sharpdbg's 21 divergences are the same method
`Thread.StartCallback()` at line 485/col 3 on macOS and 473/col 2 on Linux — CoreLib moved
between 10.0.11 and 10.0.12. **Checked 2026-09-14 on the Mac and wrong: it is the platform,
see "The patch explanation, checked" under "Resuming on the Mac".** Recorded `expected` with the note saying plainly that it is
the patch and must not be read as a platform finding; being value-fingerprinted, those
entries re-open by themselves once the boxes are aligned.

**One class was nearly blessed wrongly, and re-running it is what caught it.** `threads`
hexdbg looked like a macOS platform difference — 4 threads against 3 on both other boxes.
But both comparisons share the *same* macOS archive, so that is one observation seen twice.
Three consecutive live runs of `scenarios/threads.json` on this box gave **3, 4, 3**: the
extra `<No name>` runtime thread is timing, the flaky one already known from the arm-vs-arm
axis. Recorded **`flaky`**, not `expected`. Had it gone in as a platform note it would have
been exactly the lie the harness repeats.

`members` sharpdbg's 26 went in as **two rules, not entries**, reusing the note text
already in `graphs.json`/`shapes.json` verbatim: `Exception._stackTrace` raw bytes and
`m_handle`. Both are process addresses and were measured to change run-to-run on one box,
so fingerprinted entries would churn on every dump — the one case where a rule is right.

**Totals: +93 entries (89 `expected`, 4 `flaky`) and +2 rules; 0 removed, 0 modified.**

**Next on the axis, and it wants a decision first:** the win-vs-* pairs are 242 untriaged
on data where Windows is ten patches behind. Bump the .NET 10 runtime on the office box,
re-dump `captures-win-x64`, and the two remaining pairs can be judged without the
confound — triaging them first would attribute CoreLib churn to the platform.

The Mac's own re-dump was **37 of 37 green, zero untriaged, and needed no new triage at
all** — the 83 re-openings Windows triaged on this engine change were all already judged
in the tracked files, and every judgement held on macOS. The 50-entry class where hexdbg
and netcoredbg give the *same C# diagnostic word for word* reproduces here, which is worth
more than a green row: it is the same agreement on a second platform.

`linux-arm64` was re-dumped in the container from a bare clone (`ci_local.py --docker`),
37 of 37 green, negative controls green. **That step was load-bearing, not a formality**:
`difftest.stale`'s own help says an archive older than the engine still holds that
milestone's old refusals, so it matches the very entries the milestone made stale and the
prune quietly does nothing. The linux archive was four milestones behind. Pruning against
it would have deleted a fraction of the 825 and still reported success.

**The prune: 825 entries over three archives, `darwin-arm64` + `linux-aarch64` +
`win32-AMD64`, all three dated 2026-09-13 with all four arms.** Windows measured 1,085
stale from its own view alone; the three-platform intersection is 825, which is the
direction the tool is designed to fail in — an entry right on one platform only is kept.
Biggest classes: `nc-evaluate` 537, `nc-sizeof` 96, `nc-evalarraysindexers` 84, all M1/M1b
closures. Verified as a pure deletion, not a rewrite: 825 keys removed, **0 added, 0
surviving entries modified, 0 rule lists changed**, and all three archives re-diff green
afterwards.

**16 rules are reported stale and were deliberately not deleted** — `--prune` never
touches a rule, because only its author knows whether it is dead or a typo. They are not
evidence of a behaviour change, which was checked: 11 are the one
`*.namedVariables` netcoredbg-vs-sharpdbg rule copied into scenarios that never expand a
collection, where *neither* arm emits the field at all (the same rule still matches in
`nc-variables`); 2 are `[flaky]` rules, which match only sometimes and so read as stale on
any clean run. Deleting those two would be wrong. **Left for a person to decide.**

Two notes for whoever runs the Mac next. `get_sharpdbg.py --update` was **not** run: it
does `fetch` + `reset --hard FETCH_HEAD` and rewrites the version file, which would move
this box off the `293d77f` pin the Windows archive was diffed against. The checkout was
already at the pin, which is the condition that note actually cares about, so it was built
in place. And `cargo test` here is **146, not the 145 recorded** — all passing, nothing
ignored; the only `cfg(not(windows))` item in the engine is `exit_code`, not a test, so
this looks like the recorded number being one behind rather than a platform difference.

**Everything in this file is pushed to `origin/main`** (2026-09-13 evening, through
`0924d61`, which is M2b plus the catch-up it needed in `ROADMAP.md`, `hexdbg/DESIGN.md`
and `difftest/README.md`). A fresh clone plus the fetch steps under "Resuming on Windows"
reproduces it, and the Mac can pull Phase 3's M0, M1, M1b and M2a, and its job list below,
whenever it next runs.

**Done 2026-09-13 (Windows, office, LATEST): the suite re-dumped on the post-M1b engine,
and the survey re-run on it. 37 of 37 green, zero untriaged. M1's backlog is measured at
420 entries, down from 1,000; Phase 3's whole backlog is 1,857, down from 2,437.**

**The point of the re-dump was that the survey's numbers are only as current as the
archive it reads, and `captures-win` was from 2026-09-10 — two days before M1b.** It was
still reporting M1 at 1,000 entries that M1b had already closed, and M2's brief was
therefore not trustworthy. The fresh archive is **`captures-win-x64`** (the modern
`captures-<host rid>` naming; the old `captures-win` is superseded and kept only for
diffing). `survey_evaluator_gaps.py --captures` now defaults to the new name, and its
`--help` says why.

**The two numbers reconcile exactly, which is the check worth doing on a survey that moves
this much.** M1 lost 580 entries and the `stale` row gained 580 (56 → 636). Nothing
vanished unexplained. `paren` (104) and `keyword:sizeof` (96) left the construct table
entirely; `operator` fell 960 → 476 and `literal` 1,189 → 809.

| | 2026-09-10 archive | 2026-09-13 archive |
|---|---|---|
| M1 parser | 1,000 | **420** |
| M2 properties | 32 | 32 |
| M3 method calls | 717 | 717 |
| M4 indexers | 688 | 688 |
| stale | 56 | **636** |

**M2's brief, which is what the re-dump was for: 436 entries, and they are overwhelmingly
an *expansion*-path milestone rather than a watch-window one.** 210 are `System.Exception`'s
properties at expansion paths across three scenarios; 79 are expansion and evaluator mixed
across six; 28 a set on a get-only property and its read-back; 22/21/17 the `List`/
`Dictionary`, delegate and collection properties at expansion; 11 the property half of the
`Static members` node; 8 `Count` through the evaluator. Only **32** are in the evaluator
class proper. Choose the first getter to interpret accordingly: the payoff is in what the
variables tree shows, not in what someone types into a watch.

**1,085 stale entries are reported and NONE were pruned, deliberately.** The safe prune set
is what *no* platform's archive matches, and `captures-osx-arm64` and `captures-linux-arm64`
are both from 2026-09-09, older than this engine. Pruning against Windows alone would drop
entries a stale Mac archive still shows as live — the trap this file warns about. Handing
all three archives to `--prune` today would instead prune almost nothing, because the old
archives still hold pre-M1 hexdbg captures producing the old refusals. **So the prune is
blocked on the Mac re-dumping, and that is the Mac's job list below.** Nothing about M2 is
blocked by it.

**One hazard that turned out not to be one, checked rather than assumed.** A missing arm
(the `net9.0` arm without the .NET 9 runtime) does *not* cause a bad prune: `diffing.py`'s
`stale()` counts an entry under a pairing the run never compared as **unjudged**, not
stale, and `--prune` never touches it. An unavailable arm makes an archive thinner, not
dangerous. Do not re-derive this.

**Done 2026-09-12 (Windows, office, LATEST): Phase 3's M1b — the primitive evaluation M1
left behind. 37 of 37 scenarios green, zero untriaged after 83 re-openings triaged into
four classes; `cargo test` 145, from 121. Two netcoredbg bugs found, and one of our own.**

**What it answers.** `1u + 1`, `-(byte)3`, `sizeof(decimal)`, `"test" + ""`, `+10.5m`,
`-intUnary`, `true && false`, `1 / 0` — the half of M1's thousand entries that is about
what an expression *means* rather than what it parses to. Three modules under
`crates/engine/src/eval/`: `primitive.rs` (C#'s operator rules), `decimal.rs`
(`System.Decimal`, which Rust has no primitive for and which `10.5m` through an `f64` is
not), `fold.rs` (the tree walk).

**A second Roslyn oracle is the milestone, not the modules.** `tools/roslyn-oracle
--constants` binds each expression in a real `CSharpCompilation` and reports the type C#
gives it, the value C# folds it to, and the diagnostic C# reports — the whole specification
of primitive evaluation, taken from Roslyn rather than transcribed from the standard.
**5,110 cases: 4,713 agree, 77 correctly outside the subset, 320 deliberate divergences the
test requires to still be there.** `EVALUATOR.md` §5's M1b entry lists the six rules it got
wrong first and the four divergences, and is the thing to read before touching any of it.
The short version of the six: `1u + 1` is `uint` and not `long`; `sbyte + ulong` is CS0034
where `sbyte & ulong` is CS0019; a shift count must be *implicitly convertible* to `int`,
not merely fit in one; `(byte)300` is 44 but `(byte)-3.9m` throws; `(decimal)3.9f` is `3.9`
and not `3.900000`; and `true || 2` is an error even though the right operand is never
needed.

**The corpus is a full operand-type grid on purpose, and it still was not enough.**
`tools/gen_primitive_corpus.py` writes every primitive type against every primitive type
for every operator in both orders, because `1 + 1` and `2 * 2` — nearly everything the
suite asks — are both `int op int`, and promoting everything to `long` would have passed
them all. **Then difftest found a bug the grid could not**: `??` was answered by returning
the left operand whenever it was not null, which is right on every example, because a value
type is never null — which is exactly why C# reports CS0019 for `test_int ?? x`. The grid
had only ever asked `??` with a `null` or a `string` on the left. It asks every type now.
**Do not read that as the grid failing; read it as the two instruments catching different
things, which is the argument for having both.**

**Two netcoredbg bugs, both `gap`, both found by the diff.**

* **`sizeof(T)` is an `int` and netcoredbg reports a `uint`** — all 24 of `nc-sizeof`, both
  spellings. ECMA-334 12.8.19 says so and Roslyn folds every one to an `int`. The *values*
  agree; only the DAP `type` field differs.
* **netcoredbg misses the implicit constant expression conversion (standard 10.2.11)** —
  `1u + 1` answered `long` where C# says `uint`, and `1UL + 1` refused outright. The same
  rule hexdbg got wrong first; Roslyn settled it.

**Neither is filed upstream.** They are clear-cut and reproducible, unlike #238 and #239,
but filing is outward-facing and is yours to decide — see "the upstream replies" below for
why the last round is worth remembering first.

**50 of the 83 re-openings are hexdbg and netcoredbg giving the *same C# diagnostic, word
for word*,** with netcoredbg carrying the compiler's `error: ` prefix into DAP's `message`.
Recorded `expected`. The wording came from matching Roslyn, not from copying netcoredbg,
which is what makes the agreement worth something.

**Wired so that nothing a client already sees changed.** The Phase 1 chain walk runs first
and still returns live `ICorDebugValue`s; the fold gets a turn only when the chain refuses
on shape. Reversing the two would turn every `int` local into a synthetic and lose its
expansion. And the decision to fall through is made on *shape*, never on the error kind — a
well-formed chain that fails for its own reason ("The name 'x' does not exist in the current
context") is an `Error::Unsupported` too, and falling through on the error would have
replaced every one of those messages with the generic Phase 1 sentence.

**Also done, and it is the resume list's item 3: `eval::evaluate_tree` takes an `&Expr`.**
`condition.rs` was slicing each operand back out to source so the evaluator could parse it
again — one extra parse per operand per hit of a conditional breakpoint, on the controller
thread, in whatever loop the breakpoint sits in. It hands the subtree over now. **One trap
in it, paid for with a re-triage:** the refusal must quote the expression *as typed*,
trailing space and all, and a span trims it — `dictmims[myInts[4]].s ` is a real corpus
entry.

**One harness fix, and it matters more than it sounds.** `difftest`'s hexdbg adapter prefers
`target/release/` over `target/debug/`, so `cargo build` alone leaves a stale release binary
and the suite diffs code that is no longer there — a **green** run that measures nothing,
which is the one failure mode difftest cannot otherwise catch. It cost a 15-minute run. The
adapter now compares the binary's mtime against every `.rs` under `hexdbg/crates` and warns.

**What M1 still owes, measured and not guessed.** `?.`/`?[ ]` (125 entries) and indexes that
are not integer literals (`array1[i1]`, `lists[i1 + i2]`, `multiArray[i0,i1]`, ~136 entries)
are still refused: both need the *chain walk* extended rather than the fold, since their
receiver is a live debuggee value. `Step::Index` taking a computed integer instead of only a
literal is most of it.

**And the survey's M1 number is overstated by 168 entries (42 expressions), measured.** A
user-defined `operator +` is a *method call*, so it is M3's work — `TestOperators1..3` in
`nc-evaluate` define every operator as a static method — and
`difftest/tools/survey_evaluator_gaps.py` classifies on syntax and cannot see that. M1 is
really about 832 and M3 about 935. The tool now says so in its own output and in
`CONSTRUCT_MILESTONE`; teaching it to read the operand's type out of the capture is a
small, separate change worth its own before-and-after.

**Done 2026-09-12 (Windows, office): Phase 3's M1 — the parser, and the engine
switched onto it. 37 of 37 scenarios green, zero untriaged; `cargo test` 121, from 96.**

**The parser** (`crates/csharp-expr/src/parser.rs`) is recursive descent with precedence
climbing, and speculation with rewind for the three places C# cannot be read one token at a
time: `(` as a parenthesised expression, a cast, a tuple or a lambda's parameter list; `<`
as less-than or a type argument list; `x` as an identifier or a lambda's parameter.
Speculation is cheap because the lexer produced a `Vec`, so a checkpoint is an index and a
rewind is an assignment (and it truncates diagnostics, so an abandoned reading leaves no
trace). **1,393 expressions render identically to Roslyn's parse.** The two trees cannot be
compared node for node — Roslyn models `a?.b.c` as a conditional access over a *binding* and
we model it as a member access with a flag, and both are right — so each side renders into
the same small s-expression language and the strings are compared; `canonical.rs` carries
the rules and the two deliberate weakenings.

**A negative control is what made that test real, and it is the finding worth keeping.**
Giving `*` the same precedence as `+` **passed the entire 1,222-expression suite corpus**:
nothing in it mixes two arithmetic levels without parentheses. A corpus that cannot fail
measures nothing. `tests/corpus/grammar.txt` (177 expressions: every adjacent precedence pair
in both orders, both associativities, each ambiguity) was written to fix that and found four
bugs immediately, three of them one cause: **`>>` must not be a token**, or `List<List<int>>`
cannot close its type arguments — the lexer emits two `Gt` and the parser rejoins them when
adjacent, which is C#'s own rule from the other side; **a `<` in type position is never
less-than**, so the expression-level disambiguation must not run there (it was refusing
`x as List<int>[]`, whose next token is `[`); and **`{{` in an interpolated string**, where
Roslyn's `ValueText` leaves the braces doubled and we decode them. Also: `array1[]` now
reports CS0443 instead of parsing as an empty index, and `$exception` is recorded as a
deliberate divergence from C# with a test that fails if we ever start refusing it.

**Then the engine switched onto it.** `eval.rs` and `condition.rs` both parse with
`csharp-expr`; two hand-written tokenizers are gone, and `condition.rs`'s own `unescape`
with them. **Phase 1 behaviour is unchanged and the suite is what says so**, not the author.
The whole difficulty was in *not* changing anything a client sees, because difftest's
entries are fingerprinted on the engine's exact refusal text: **`this` and `int` are keywords
to a real parser** and had to be given back their old reading as root names (`this.int_i` is
in the corpus; `int.MaxValue` has to keep failing by name); **a condition's operands are
sliced from the source and handed to the evaluator as written**, because the recorded
messages quote them (`i + 1 == 2` says "'i + 1' is not evaluated ...", not something about
`+`); and **`=`, `&`, `|` and a `!` after a value are still refused before parsing**, now off
the lexer's tokens rather than a character scan that had to know about quotes.

**Next, in this order — this is the resume list.**

1. ~~**Re-dump the captures, then re-run the survey.**~~ **Done 2026-09-14, and
   `captures-win-x64` is current as of M3a** — do not re-dump before surveying, it is a
   forty-minute run for nothing. `python difftest/tools/survey_evaluator_gaps.py --captures
   captures-win-x64` reads the engine's live answers out of it and is the brief for whatever
   comes next; the archive is gitignored, so this holds on *this box* and a fresh clone must
   dump once. Re-dump after any milestone that changes an answer, never before reading.
   Remember the tool classifies on syntax, so it overstates M1 by 168 entries (a
   user-defined operator is a method call).
2. **The rest of M1, which is chain work rather than fold work**: `?.` and `?[ ]` (125
   entries) and indexes that are not integer literals (`array1[i1]`, `lists[i1 + i2]`,
   `multiArray[i0,i1]`, ~136 entries). **M3a did part of `?.` and only part**: a
   null-conditional link inside a chain that contains a *call* is walked by `binder.rs`, so
   `MethodCallTest?.Calc2()` answers, but a plain `a?.b` with no call in it is still Phase
   1's shape and still refused. Do not read the survey's M1 count as untouched, and do not
   assume `?.` is unbuilt. Both have a live debuggee value as the receiver, so
   they extend `phase1_chain`'s walk — `Step::Index` carrying an expression to be folded
   instead of a `u32` literal is most of it, and the fold already computes the integer.
   Watch the refusal messages: `a[-1]` currently says "'a[-1]' is not evaluated ...", and
   turning it into "'-1' is not a valid index" re-opens entries.
3. ~~**M2 proper, properties**~~ **— M2a done 2026-09-13 (Windows, evening).** The
   `Memory` implementation over ICorDebug and the first debuggee IL the interpreter runs are
   both in; the evaluator class went 32 entries to 0. Both rules predicted above did bite,
   and the file's header says how each was answered. **What is left is M2b**, below.

4. ~~**M2b — properties at expansion paths**~~ **— done 2026-09-13 (Windows, evening).**
   The header has what it found. M2 is closed, both halves.

5. ~~**M3 — method calls**~~ **— M3a done 2026-09-14 (Windows).** The binder, the intrinsic
   boundary, cross-assembly `MemberRef`, `Value::Str` and `ldstr`, the address-of opcodes,
   and `Interpreter::invoke` so a bound call emits exactly what a `callvirt` emits. The
   header has what it found. **What was left was M3b, item 7, done 2026-09-15**; what is
   left of *that* is item 8, the struct copy.

6. ~~**Two reference sources we do not have, and should, before M3b.**~~ **Done 2026-09-14
   (Windows), all three parts, and the pin found a real drift on the way in.** The brief is
   kept below because its reasoning is still the rule; what changed is at the end of it.
   Decided 2026-09-14
   after M3a, from a specific cost: the `RuntimeHelpers.GetMethodTable` placeholder took
   about fifteen minutes of instrumenting the engine and re-running a scenario to find, and
   the fact is written in `dotnet/runtime` **with a comment saying the JIT replaces the
   body**. It was a grep we could not do.

   **What we actually hold today is interface declarations and nothing else**: `refs/coreclr-inc`
   is `cor.h`, `cordebug.idl` and `corhdr.h`, 460K in total. Every question about what a
   CoreLib body *contains*, or what an ICorDebug method really does when it fails, is
   currently answered by running the debugger and reading what comes back. That is the right
   instrument for "what is this program doing" and the wrong one for "what does this method
   say".

   * **`tools/get_runtime_src.py`** — a shallow, sparse checkout of `dotnet/runtime` into
     `refs/runtime` (gitignored, like the oracles), limited to
     `src/libraries/System.Private.CoreLib` and `src/coreclr/debug`. MIT, so reading is
     fine and copying needs attribution, exactly the rule `refs/netcoredbg` already carries.
     **Pin it to the runtime version the suite tests against**, and record the pin beside
     `refs/sharpdbg-version.txt`: reading a CoreLib that is not the CoreLib in the debuggee
     is its own trap, and it is the kind that reads as certainty. It pays for itself
     immediately on M3b's `MethodSpec` work and on the `Str`-field refusals in
     `Exception.Message`, both of which are questions about what a specific CoreLib body does.
   * **`tools/lowering-oracle`** — a snippet in, its IL out, built on the SDK we already
     require. This is the higher-value one because it is *predictive* rather than forensic.
     M3a learned by refusal that `$"{First} {Last}"` lowers to `String.Concat` while
     `$"({X},{Y})"` lowers to a `DefaultInterpolatedStringHandler`; M4 should be able to ask
     what `dict["c"]` and `span[i]` lower to **before** building a binder for them, and M5
     what a query chain lowers to. Same shape as `tools/roslyn-oracle`: the compiler
     answering, offline, with its output committed so the test needs no SDK.

   **And a pin discipline gap found while checking this.** `tools/fetch_idl.py` fetches from
   `dotnet/runtime/main` — unpinned, where both oracles are pinned to an exact commit so a
   judgement is attributable to a build. The IDL is stable enough that nothing has gone
   wrong, which is precisely why it has not been noticed. Pin it in the same change.

   **What this does not change.** Source is for knowing what to *expect*; the harness is for
   confirming what the program actually *does*, and some facts have no document — "is
   `System.Console` loaded at this stop" is a property of a running process. There is also a
   discipline risk worth stating plainly: reading runtime internals invites implementing
   against them, which is the opposite of what this interpreter is for. When a CoreLib body
   turns out to be a placeholder the JIT rewrites, **the right answer is to refuse and say
   so, not to reimplement what the JIT would have done.** `vsdbg` stays out of scope on both
   counts: its EULA is not MIT and it is not to be decompiled under any reading.

   **What it is, now that it is built.** `tools/runtime_pin.py` holds the pin — runtime
   10.0.1, tag `v10.0.1`, commit `138d5fe8` — and both fetchers read it, so there is one
   commit to bump and one place that says why. `tools/get_runtime_src.py` is a shallow,
   sparse checkout into `refs/runtime` (gitignored, 2,217 files, 39 MB) and carries
   `--grep RE`, which prints the pin first so an answer is never quoted without the build it
   came from. `tools/lowering-oracle/` is the predictive one: `--ask 'dict["c"]'` answers
   `callvirt Dictionary<string,int>::get_Item(!0)`, and a 79-line corpus of the constructs
   M4 and M5 will meet is committed with its answers in `corpus/lowering.jsonl`, readable
   with no SDK. Both tools warn when this box's `dotnet` disagrees with the pin.

   **The pin found a real drift, which is the whole argument for pinning.** `fetch_idl.py`
   had been reading `dotnet/runtime/main`, and the committed `bindings.rs` had been
   generated from a `main` that is *ahead* of the runtime the debuggee runs:
   `gen_cordebug.py --check` went stale the moment the pin landed. At v10.0.1 the IDL
   declares `ICorDebugProcess11` and `ICorDebugMemoryRangeEnum`; the `main` we had been
   reading has replaced them with `ICorDebugProcess12::GetAsyncStack`, and had also gained
   `tdExtendedLayout` and `COR_ILEXCEPTION_CLAUSE_R2R_SYSTEM_EXCEPTION`. **Nothing outside
   `bindings.rs` used any of them**, so nothing was broken and nothing needs re-triage —
   `cargo test` is 166, unchanged, and the suite is unchanged. But that is luck, not
   design: an interface swapped at the same position is exactly the shape that puts a call
   in the wrong slot, which is hard-won fact 4's failure with no symptom. `bindings.rs` is
   regenerated at the pin and committed.

   **Three things learned building it, each of which had cost an answer first.** The sparse
   set needed `src/coreclr/System.Private.CoreLib` as well as the libraries half — the
   motivating `GetMethodTable` is declared in the *CoreCLR* tree, so the first checkout
   found its callers and not its body, and an absent tree greps exactly like absent code.
   `git -C refs/runtime rev-parse HEAD` on a half-made checkout answers with
   **hexdbgProject's own HEAD**, because git discovery walks up; the tool now insists the
   work tree is where it thinks it is. And the lowering oracle's splice marker has to be
   alone on its own line, because the prelude's header comment says the word `/*SNIPPET*/`
   while explaining it, which made a plain `IndexOf` find line 1 and every answer come back
   as the whole probe method.

   **One recorded finding now looks doubtful, and it is flagged rather than changed.**
   *(Checked on the Mac 2026-09-14: the doubt was right, the cause is the platform, and the
   notes are corrected — "The patch explanation, checked" under "Resuming on the Mac".)*
   This file explains `nc-nojmcasyncstepping`'s 21 sharpdbg divergences — `Thread.
   StartCallback()` at line 485/col 3 on macOS against 473/col 2 on Linux — by saying
   "CoreLib moved between 10.0.11 and 10.0.12", and those entries are recorded `expected`
   on that reading. With the new tool it is a two-minute check, and it does not hold up:
   fetching both patches and diffing their whole `src/` trees, **`Thread.CoreCLR.cs` is
   byte-identical between v10.0.11 and v10.0.12** (`StartCallback` is at source line 102 in
   both), and the only file that differs anywhere in the sparse set is
   `src/libraries/pretest.proj`. Neither reported line is near 102 either, so whatever those
   numbers are, they are probably not source lines in this file.

   **This is evidence, not proof, and it is deliberately not acted on here.** The repo tag
   `v10.0.N` need not be the exact tree a shipped patch was serviced from, and the reported
   line could come from a different assembly or a different sequence-point mapping
   altogether. The rule in `CLAUDE.md` is to start from the record and check deliberately
   rather than re-derive in passing, and those entries are value-fingerprinted, so they
   re-open by themselves once the boxes are aligned. **The right session for this is one
   with both platforms in reach**, which is the Mac's. Worth noting that this is the first
   question the reference checkout has answered that the harness could not.

   **What it answers, in one line each, that no session had asked before.** `grid[i, j]` is
   `call int[,]::Get(int,int)` — an array-class method, not an opcode. `n ?? 0` is
   `Nullable<int>::GetValueOrDefault()`. `d + 1` is `decimal::op_Addition` against
   `decimal::One`. And the Phase 3 gate, `people.Where(...).Select(...).ToList()`, is three
   `Enumerable` calls over a cached-delegate `<>c` display class whose four generated bodies
   the tool prints beside it.

7. ~~**M3b — everything generic, and the three things M3a refuses by name.**~~ **Done
   2026-09-15 (Windows), all but the struct copy, which is item 8 with its payoff measured.**
   The header has what it found; the brief is kept below because its reasoning is the
   record, and its first prediction — that `Source` walks into `TargetSite` — held exactly.
   The order is the
   order the refusals already sit in, because each one is a recorded entry saying what is
   missing. **Item 6's tools are for this, and the first question is already answered.**
   `python tools/get_runtime_src.py --grep 'virtual string. Source'` reads the getter that
   the `MethodSpec` bullet below refuses on, and it is one line:

       get => _source ??= HasBeenThrown
           ? (TargetSite?.Module.Assembly.GetName().Name ?? "<unknown>")
           : null;

   So the refusal is not really about `MethodSpec` in the abstract — it is about a body that
   walks `TargetSite` into reflection. Worth knowing *before* implementing `MethodSpec` and
   finding out this row still does not close, which is exactly the fifteen minutes item 6
   was built to stop spending.

   * **`MethodSpec` tokens (`0x2b`)**, a generic method instantiation. `System.Exception`'s
     `Source` getter now refuses on exactly this — M2b refused it earlier, at `ldloca`,
     which M3a implemented — so that row is the smallest possible test of getting it right
     and it is already in the corpus twice (`graphs`, `nc-exceptionbreakpoint`).
   * **An `Instantiation` built from a receiver's `ICorDebugType`** (§8 question 2). This is
     the one that unlocks the count: `nc-generic` is 261 entries of calls carrying type
     arguments, and `getter.rs` still walks away from a generic type's property for the same
     reason. Explicit type arguments are already on the AST (`ichofmy.retu<int>(15)`);
     inference is C#'s method type inference restricted to exact and lower-bound inference,
     which is what the corpus's `ichofmy.rett(15)` spelling asks for.
   * **`Value::Struct`**, §8 question 1's copy. `mcTest3.Calc1(1.0M)` refuses because a
     `decimal` argument is a struct with no stack type of its own, `varStruct3.ToString()`
     refuses for the same reason on the receiver side, and `point.ToString()` in `generics`
     gets one step further and refuses at a `stfld` through a managed pointer — which is
     precisely the write §8 question 1 says should land in *our* bytes.
   * **Extension methods**, which are not generic but are a scan rather than a lookup: a
     static method of some other class entirely, found over every `[Extension]` type in
     scope. `lists.ElementAt(0)` and `s.WordCount(1)` refuse with C#'s own CS1061 including
     its extension-method clause, so the entries say what is missing.

   **Two smaller things M3a leaves, both with the reason.** `Object.ToString()` on a generic
   type is handed back rather than answered, because `Type.ToString()` spells it
   ``CHILDOFMY`1[System.Int32]`` and this engine spells it `CHILDOFMY<int>`; inventing a
   third spelling is worse than refusing, and the refusal a user currently sees for
   `ichofmy.ToString()` is the placeholder sentence, which is true but describes the
   mechanism rather than the missing feature. And `getter.rs`'s own hierarchy walk still
   stops at a base declared in another assembly, where `binder.rs`'s no longer does —
   that is M2b's recorded behaviour and moving it re-opens entries, so it wants a session
   where that re-triage is the task.

   **And one intrinsic that is free, found while writing the triage notes.**
   `TwoDimInt.intLength` is `ints2dim.Length` on an `int[,]`, and `System.Array`'s `Length`
   accessor reaches a generic method in CoreLib, so it halts at a MethodSpec. But `Length`
   is squarely inside the rule `eval/intrinsic.rs` states — a pure function of a value
   already in hand — and `Memory::array_length` already computes it. That row may close
   without resolving a `MethodSpec` at all, and it is the cheapest thing on this list.

8. ~~**M3c — the struct copy, §8 question 1's answer built.**~~ **Done 2026-09-15
   (Windows), and the payoff was smaller and the piece more load-bearing than the brief
   guessed.** `Value::Struct { ty, fields }` is a **field map the interpreter owns**, not
   the bytes the brief named — `initobj` on a `Nullable<T>` needs the zero of a type with
   no live instance, and ICorDebug gives neither a size nor a layout for a bare type, so a
   metadata map is the only thing that answers a copy read *and* a copy default. **The
   frames became an explicit stack** (`Interpreter::frames`), because a struct getter's
   `this` is a pointer into its *caller's* frame and M3's Rust-recursion frames could not
   see across; a `ManagedPtr` carries a frame serial now and is followed from any depth.
   Opcodes added: `initobj`, `newobj` on a struct `.ctor` (zeroed copy + ctor, no
   allocation), `ldobj`/`stobj`/`ldind`/`stind`, `ldflda`/`ldsflda`, `box`/`unbox`/
   `unbox.any`, `isinst`/`castclass`, `ldtoken`/`sizeof`, `constrained.`, `conv.ovf` and
   checked arithmetic (a *throw*), `switch`, array-index-out-of-range as the program's own
   throw. Fixed a mislabelled opcode range: `add.ovf` decoded at the byte for `conv.ovf.i1`.
   Engine: `to_stack` builds copies; `default_of`/`is_value_type`/`nullable_of`/
   `constructed_value_type`/`unbox`/`type_size`/`address_of`/`read_memory`/
   `virtual_target_of_type` are the new `Memory` questions; instance-field ids are deduped so
   a copy's `ldfld` lands. Rendered: `System.Decimal` (with an `op_Addition` intrinsic) and a
   null `Nullable<T>`. **The five corpus rows all now RUN where M3b stopped at a struct
   receiver — and four stay `gap`**: `Calc1(1.0M)` is `1.0` because `decimal.One` is an
   uninitialised static (§8 q3, arithmetic correct), `SortedSet.Min`/`ValueRef` return a
   struct-with-children/byref a synthetic cannot spell, `point.ToString()`'s handler
   allocates. **The one that had to be caught: interpreting the `decimal` ctor reaches deep
   CoreLib generic-math that recursed the value walk until the controller thread overflowed
   its stack and aborted** — a depth guard on `to_stack`/`zero_of` and the pointer helpers
   turns a runaway into a refusal, §8 q5's budget for the value walk. `cargo test` 182, from
   171; `Lazy<T>.Mode` closed and five gap classes across `nc-evaluate`/`views`/`generics`,
   all 37 green. **What is left of
   M4 is item 9: the *indexer expression*, `simpleInt[0]` and `dict["c"]`, which the copy
   unblocks but does not itself build.**

8a. ~~**Before M4 — what a second read of M3c found (2026-09-15, Windows, evening).**~~
   **Written 2026-09-17, verified 2026-09-18 (Windows) — the account of the verification is
   at the top of this file, and it left one thing open that is now its own item: hexdbg
   presents a *throw* as a refusal (`success: false`), where §8 q4's settled rule says a
   throw follows vsdbg. The rule was applied inside the interpreter and never carried out to
   the DAP surface. That is a session change, not evaluator work, and it re-opens every
   recorded throw, so it wants its own sitting.** The brief as written: M3c
   was reviewed end to end by a second model after the session that built it, against
   ECMA-335 and the engine, with every gate re-measured on this box (`cargo test` 182, 37
   green live, controls pass). Six findings, each confirmed in the code. None is a wrong
   answer the harness has seen, because no corpus row reaches them yet — which is exactly
   why they are written here rather than left to be rediscovered. **Three are small and go
   first, each with the test that would have caught it:**
   - **`Nullable<T>` is handled at `box` and forgotten after it** (`cil/src/interp.rs`:
     `UnboxAny`, `Unbox`, `cast`; only `box` asks `nullable_of`). `unbox.any Nullable<int>`
     on null throws NullReferenceException where III.4.33 yields an empty nullable; `o as
     int?` on a boxed int is `isinst Nullable<int>`, which III.4.6 defines as a test for a
     boxed `int`, and `cast` answers null; `(int?)(object)5` yields a bare `I32`, not the
     `{hasValue, value}` struct, so `(int?)(object)0` reads as `HasValue == false`.
     Everyday C#, and a wrong value rather than a refusal. `unbox.any` on a `Value::Boxed`
     also never compares the box's type with the token, so `(long)(object)5` returns an
     `I32` where the CLR throws InvalidCastException.
   - **`isinst`/`castclass` against an interface answers false.** `is_assignable`
     (`engine/src/eval/memory.rs`) says in the comment above its last line that it should
     refuse until it has the interface table, then returns `Ok(false)`. A getter with
     `x is IFoo` silently takes the wrong branch. Refuse, as the comment says.
   - **An enum's zero has the wrong shape.** `to_stack` puts a debuggee enum on the stack as
     its underlying integer (`values::stack_element_type`), but `zero_of_inner` builds an
     enum type as a one-field struct `{value__: 0}`, so `default(E)`, `initobj` on an enum
     local, or a `Nullable<E>` default never compares equal to a live enum value.
     `zero_of_inner` should ask `is_enum` and answer the underlying zero, the same branch
     `to_stack` takes.

   **One is a rule to settle, then apply once.** The new opcodes *throw*
   NullReferenceException (`ldind`/`stind`/`ldobj`/`stobj`/`unbox`/`unbox.any`) where the
   old ones *refuse* (`null_reference()` in `ldfld`/`stfld`/`ldflda`/`ldlen`/`ldelem`/
   `callvirt`); `element_at` refuses a null array and throws on a bad index; and
   `int_op32/64` still refuse division by zero and let `i32::MIN / -1` wrap where the
   program throws DivideByZeroException / ArithmeticException. §8 question 4 says a real
   exception from a real read is a throw; M3c applied that to overflow and not to the rest.
   One answer per event, and then `x.Length` with `x == null` stops being `success:false`.

   **One is a correction to item 8's account, not a bug.** `Interpreter::pin`, `pinned`
   and `read_through` — the struct-receiver copy the commit message describes — have no
   caller in the engine; `pin` serves `Value::Boxed` receivers only. Both entry points
   (`getter.rs`, `binder.rs`) hand a struct receiver in as `Value::Obj(intern(handle))`, so
   a struct getter's `ldarg.0; ldfld` reads the debuggee through `read_field`, and a
   mutating getter's `stfld` is refused by `write_field`. §8 question 1's guarantee holds
   **by refusal, not by the copy**. `Value::Struct` is the copy for what the IL itself
   builds or loads (`ldloc`, `newobj`, `ldelem`, `initobj`), and that is fine as it is;
   `EVALUATOR.md` §8 q1 should say so. One visible side effect: `return this` in a struct
   method (`ldarg.0; ldobj T`) fails as "ldobj through an object reference", a bad-IL
   message for valid IL.

   **One belongs to M4 and is in item 9's brief:** interface dispatch. **Also from the
   read, all low, named so nobody re-derives them:** a primitive on the stack answers *any*
   `ldfld` with itself (`read_field_of_inner` has no `m_value` check — it is what makes
   `(int?)(object)5` accidentally right); `store_inner` on a `Value::Boxed` holder replaces
   the whole struct with the field value when the field is unknown, where the `Struct` arm
   two lines above returns `Invalid`; an unwritten `.locals init` local reads as `I32(0)`
   from `ldloc` whatever its declared type (`Body.locals` has the `TypeId`, `default_of`
   exists) and as a refusal from `deref`; `ldind.i1/u1/i2/u2` and `stind.i1/i2` through a
   *managed* pointer do not narrow (the unmanaged path does, correctly); `Value::Boxed` has
   value semantics where the CLR has reference identity (`dup` deep-clones a box), which
   C# rarely emits; `new_object` discards the ctor's return, latent until a ctor intrinsic
   exists. **Checked and found correct**, so do not re-check: every opcode number in
   `opcode.rs` against III.1.2.1 including the neighbours of the fixed range; stfld/stobj/
   stind/stelem/initobj operand order; every `conv.ovf` and checked-arithmetic arm; `switch`
   offsets; struct copies really copy (no `Rc`, deep clone on `ldloc`/`ldarg`/`ldfld`/`dup`/
   `ldelem`); stale frame serials are refused by name; both depth guards fail closed and are
   balanced on the error path; everything resets per evaluation. The tests in
   `tests/interpret.rs` cover each new mechanism's happy path once and never the branch
   that separates it from the naive implementation, which is why `cargo test` saw none of
   the above.

9. ~~**M4 — indexers.**~~ **Done 2026-09-18 (Windows, second sitting).** Built: interface
   dispatch (the thing this item said did not exist), the indexer expression through
   `get_Item`, the array pseudo-methods `int[,]::Get`/`Set`/`Address`, `is_assignable` from
   the interface table, and the two `System.Type` intrinsics `Dictionary.FindValue` opens
   with. `cargo test` 189. **Every indexer value hexdbg answers is corroborated by both
   oracles**, and 564 of the 1,142 entries in `nc-evalarraysindexers` went stale. The full
   account is at the top of this file; what it did *not* build is the `views` indexer row,
   and the reason is there too. Two items came out of it, 10 and 11 below. The brief it was
   written from follows, kept because its predictions were checked against the result: the
   interface-table half was right, `rendered_params` was the right tool, and `TestTimeOut()`'s
   recorded cause was wrong exactly as it said.

   **M4 — indexers.** `EVALUATOR.md` §5: M2's getter interpretation plus M3's argument
   binding, and the survey's 688 entries, 640 of them in `nc-evalarraysindexers` under a
   dozen spellings each. The lowering oracle has already answered what `dict["c"]` and
   `grid[i, j]` compile to (item 6). Also the array-type `Get` that `TestArray2Arg` reaches
   (`int[,]::Get(int, int)` is a `MemberRef` on an array `TypeSpec`; M3b names it and M4
   reads it through `Memory::read_element`), and the indexer *row* on an expansion, which
   is now the one member left disagreeing on every generic collection in `views`.
   **Interface dispatch does not exist yet, and `dict["c"]` needs it** (found 2026-09-15,
   evening, reviewing M3c — do not rediscover it mid-session). `override_on_type`
   (`engine/src/eval/memory.rs`) walks the class chain only (`values::hierarchy`), matches
   by name and *signature bytes*, and skips `newslot` methods — which is what C# marks every
   implicit interface implementation with. So `callvirt IEqualityComparer<T>::GetHashCode`
   on the real comparer object, and a `constrained.` call to `IComparable<T>::CompareTo` on
   an `int`, both come back as the interface method itself and refuse with "has no IL body
   to interpret". The `TestTimeOut()` adjudication in `nc-evaluate` records that refusal as
   a func-eval: the verdict `gap` is right, the cause in its note is not. `Thread.Sleep(int)`
   is `ArgumentOutOfRangeException.ThrowIfLessThan(millisecondsTimeout, Timeout.Infinite)`,
   a generic `where T : IComparable<T>` whose `value.CompareTo(other)` is that
   `constrained.` call — and that guard pattern is all over .NET 8+ CoreLib, so any getter
   that passes through argument validation hits it. M4 needs the interface table:
   `InterfaceImpl` rows plus `MethodImpl` for explicit implementations, the boxed class's
   implementation for a `constrained.` on a primitive, and a signature comparison made
   *under the instantiation* rather than byte for byte, since `IComparable<T>.CompareTo(!0)`
   and `Int32.CompareTo(int32)` never match as bytes. `is_assignable` (item 8a) wants the
   same table.
   **Two things checked on 2026-09-18 so the next session does not re-derive them.**
   `EnumInterfaceImpls`, `GetInterfaceImplProps` and `EnumMethodImpls` are **already in the
   committed `bindings.rs`** (`crates/icordebug/src/bindings.rs`, the `IMetaDataImport`
   vtable), so the interface table needs **no `fetch_idl.py` regeneration and no pin bump** —
   what is missing is the `metadata.rs` wrapper over them, not the binding. And the
   "signature comparison under the instantiation rather than byte for byte" already has its
   tool: `rendered_params` (`engine/src/eval/memory.rs`) renders a signature's parameters as
   **C# type names**, which is the one vocabulary two modules share, and exists because
   `member_ref` hit exactly this problem. `override_on_type` still compares `props.signature`
   bytes and skips `newslot`, which is why no implicit interface implementation is ever
   found; those are the two lines to change.
   **The first row that proves the gap is in the suite now**: `Probes.BoxedIsLabelled` in
   `basics` — both oracles answer `false`, hexdbg refuses, recorded as a `gap` that re-opens
   by itself when this lands.
10. **`SortedList`'s `E_INVALIDARG` — diagnose before fixing.** Eight rows in
    `nc-evalarraysindexers` (`slist["one"]` and its spacing variants) refuse with
    `GetFieldValue failed: E_INVALIDARG (0xADDR)`. M4's interface dispatch resolves
    `IComparable<string>::CompareTo` to `String.CompareTo(string)` and the comparison runs
    into CoreLib's culture path, where a field read fails. **The cause is not diagnosed and
    the entry's note says so** rather than claiming one. First move: make the refusal name
    the field and the declaring type instead of only the HRESULT (`values.rs` `field_of`),
    which is right whatever the cause and will probably reveal it. Do not start from the
    assumption that the dispatch is wrong.

11. ~~**`may_be_uninitialised` — the promise §8 made and the code never kept.**~~ **Done
    2026-09-18 (fourth sitting).** Built as written: the flag comes from
    `values::uninitialised_static` (a `.cctor` in the declaring type's metadata, and storage
    that reads as null or all-zero bytes) and rides on `Variable`, set for an evaluated
    expression and for every static row in the variables tree. The re-triage was the task and
    it was exactly the 35 predicted rows, one class, still `gap`. **One thing the brief did
    not say and the work found:** the 35 split across *two* evaluators, 19 through the Phase 1
    chain walk and 16 through the binder, and the only difference between them is that
    `str[2 + 2]` has an operator inside the index where `str[2]` does not. Fixing one and
    calling it done would have left 16 rows on the old message and a green-looking half-fix;
    the live run is what said so.

12. ~~**A bare E_FAIL must not be reported as "the type has not been loaded".**~~ **Done
    2026-09-19 (Windows).** Both halves, and the second half widened the first: on Windows the
    offender is **`CORDBG_E_STATIC_VAR_NOT_AVAILABLE`**, not `E_FAIL`, which this box never
    produced. All three HRESULTs now name themselves and say only what they license; `read_static`
    names the field, its declaring type and its instantiation. 31 rows re-triaged in five classes,
    one of which was filed under the wrong cause and became item 14. The account is at the top of
    this file and in `difftest/README.md`. **Next is M5.** The brief it was written from follows,
    kept because its diagnosis of E_FAIL was right and its scope was one HRESULT too narrow.

    **Item 12, as it was written.** Found on the
    Mac 2026-09-18 and recorded as a `gap` over 19 rows in `nc-evalarraysindexers` (the
    `dictis[...]` account at the top of this file). `values.rs::static_read_error` maps three
    HRESULTs — `CORDBG_E_CLASS_NOT_LOADED`, `CORDBG_E_STATIC_VAR_NOT_AVAILABLE` and plain
    `E_FAIL` — onto one confident sentence. The first two say what the sentence says; **E_FAIL
    says nothing**, and it is what the Mac returns for
    `EqualityComparer<int>.<Default>k__BackingField` on a type the program is demonstrably
    using. The mapping was added for a real reason (macOS answers a bare E_FAIL where Windows
    answers `CORDBG_E_CLASS_NOT_LOADED`, `nc-evaluate`'s `test_nested_3`) and the fix is not
    to drop it but to **stop claiming to know which case it is when the HRESULT does not
    say** — the same hedge item 11 wrote for a static that reads as null, for the same
    reason. **This is Windows work or a coordinated change, not a Mac one**: it alters
    refusal text on all three platforms and re-opens every entry keyed to it, so the re-triage
    is the task rather than a passenger. **Second half, cheap and independently right**: the
    static read path still does not name what it was reading. Item 10 gave instance field
    reads that treatment (`describe_field_read`) and it answered that question in a single
    run; `read_static` in `eval/memory.rs` has the field token and the instantiated type in
    hand and says neither. Naming them is what turned this divergence from a mystery into a
    diagnosis, and it was done as a throwaway patch and reverted — it should just be there.

13. **Two staleness guards the corpus does not have.** Both found on the Mac 2026-09-18 while
    chasing a red `basics.rs`; neither is the rebuild that fixed it.
    * `crates/engine/tests/basics.rs:24` builds the debuggee `if !dll.is_file()` — **only
      when it is absent, never when it is stale.** This time it produced a red test with a
      baffling value (`total` = 9, assigned on the BREAK line, because a stale PDB mapped
      line 48 to the next statement); it can as easily produce a green run against old IL.
      `CLAUDE.md` already warns about exactly this shape for `target/release/hexdbg.exe`.
      Compare mtimes against the project's sources, or always build.
    * **`difftest/corpus/Basics/Program.cs` carries a promise it broke.** The appended
      `Probes` block says it was appended so that "every existing line keeps its number" —
      and the same commit (`232fbbd`) added `using System;` at line 1, moving every line down
      by one. The archives show it: `Basics.Program.Probe` is line 47 before and 48 after.
      Nothing to fix in the code — the current archives are self-consistent at the new
      numbering — but **the comment should say that it happened once**, or the next reader
      will trust a guarantee the file does not keep.

14. **A static the runtime never allocated storage for: can the engine answer it?** Found
    2026-09-19 (Windows) by item 12's naming half, and deliberately not built inside a
    re-triage. `Delegate.GetTarget()` is one comparison —
    `return (_methodPtrAux == IntPtr.Zero) ? _target : null;` — and the only thing hexdbg
    cannot do is the `ldsfld` of `System.IntPtr.Zero`, because `GetStaticFieldValue` answers
    `CORDBG_E_STATIC_VAR_NOT_AVAILABLE` for it. Ten rows in `nc-evaluate` are `gap` on that
    alone, and both oracles pay a func-eval for the same answer.
    **The tempting rule and why it is not obviously sound.** coreclr returns that HRESULT when
    the static's address is null, and a field with no storage cannot have been written to, so
    it would read as its type's default — 0 for `IntPtr.Zero`, which is also what the source
    says it is. But a null address from the DAC is not *only* "never allocated": the same
    return covers a lookup that failed for its own reasons, and answering a confident 0 there
    would be the exact mistake item 12 just finished undoing, one layer down. **So the
    question to settle first is what separates the two cases, not what value to print.** A
    narrow start that does not need it: `System.IntPtr.Zero` specifically is a constant by
    definition, and `eval::intrinsic` is already where "a pure function of a value in hand"
    lives (`String.Length`, item 10). One intrinsic would turn `Delegate.Target`,
    `Delegate.Method` and `HasSingleTarget` from func-eval refusals into answers; it would
    also be a second place the engine knows a CoreLib fact, which §8 should be asked about
    before it becomes a habit.

15. **M5 — lambdas and LINQ.** ~~The design pass~~ **done 2026-09-19; the lambda half is
    built and green (`difftest/README.md`, "M5's first half"), and everything below about the
    LINQ half still stands and is the next work.** What the lambda half cost, against what this
    brief predicted: the four pieces were the four pieces, sharpdbg was the oracle on day one, and
    the corpus needed six expressions rather than a project. **What it did not build, deliberately
    and recorded rather than hidden**: a lambda parameter is read as a whole value only
    (`p => p.Name` is a chain rooted at `p`, and the chain walk resolves against the frame), and
    the parameter's C# type comes from the CLR stack type, so a `List<bool>` predicate reads `int`
    and refuses in the fold rather than answering wrongly. Carrying the delegate's own `Invoke`
    parameter types through fixes both and waits for a corpus row that asks. **The LINQ half has
    not started.** The brief it was written from follows, unchanged.

    **M5, as it was designed 2026-09-19 (Windows) from a measured
    baseline rather than from the one-line milestone entry.** `EVALUATOR.md` §5 says M5 is
    "delegates as AST closures; `invoke_delegate`", and the survey says **0 recorded entries**
    — "the gate is a new scenario, not a backlog item". That is still true, and it is why this
    brief starts with what was measured instead of what is in the file.

    **The baseline, measured.** Two throwaway scenarios against `corpus/Collections` at the
    `collections` marker (a `List<int>` of 1000 and a `Dictionary<string,int>`), three arms,
    live. Not committed — they were probes, and what they found is here:

    | expression | netcoredbg | sharpdbg | hexdbg |
    |---|---|---|---|
    | `x => x` | `SyntaxKindNotImplementedException: Parameter not implemented!` | `The delegate type could not be inferred.` | the Phase 1 refusal sentence |
    | `list.Find(v => v > 990)` | same refusal | **991** | argument not evaluated |
    | `list.Exists(...)` / `TrueForAll(...)` / `FindIndex(...)` | same refusal | **true / true / 991** | argument not evaluated |
    | `list.FindAll(...)` / `ConvertAll(...)` | same refusal | **Count = 1 / Count = 1000** | argument not evaluated |
    | `list.Any(...)` / `Count(...)` / `First(...)` / `Sum()` / `Where(...)` / `Select(...)` | refusal, and `list.Sum()` is `error: 0xADDR` | *"does not contain a definition for …"* | *"does not contain a definition for …"* |
    | `list.AsReadOnly()` | `{ReadOnlyCollection<int>}` | `Count = 1000` | allocation, refused |
    | `list.IndexOf(500)` | `500` | `500` | **allocation, refused** |
    | `list.BinarySearch(500)` | `500` | `500` | **`leave` is an opcode this interpreter does not implement** |

    **Four findings come out of that table and each one changes the plan.**

    * **There is an oracle for the lambda half, and it is sharpdbg.** netcoredbg cannot parse a
      lambda at all — its `StackMachine.cs` maps a fixed list of Roslyn `SyntaxKind`s to its own
      opcodes and no lambda kind is in it, so the walk hits `default:` and throws
      (`refs/netcoredbg/src/managed/StackMachine.cs`, the `SyntaxKindNotImplementedException` at
      the end of the switch). sharpdbg answers real values for `List<T>`'s predicate methods.
      **So M5's first half is differentially checkable on the day it is written**, which the
      "0 entries" row made it look like it would not be.
    * **sharpdbg gets there by loading an assembly into the debuggee**, and that is the sharpest
      contrast this suite has produced. `DelegateMaterializerCompiler.cs` Roslyn-compiles a
      helper assembly with a collectible `AssemblyLoadContext`, `DebuggeeDelegateAssemblyLoader`
      loads it **into the target process**, and the lambda runs there. It is the same strategy
      Roslyn's own ExpressionEvaluator uses for VS. hexdbg's answer to the same expression, if
      M5 is built as designed, is computed without the debuggee executing one instruction. That
      is the ROADMAP §5 argument stated as a measurement rather than a claim, and it belongs in
      the README when the rows land.
    * **LINQ's blocker is not the lambda, not allocation, and not lookup scoping — it is that
      `System.Linq.dll` is not loaded in the debuggee.** Both sharpdbg and hexdbg refuse
      `list.Where(...)` with a C#-accurate CS1061, and `System.Linq.Enumerable` resolves for
      nobody; sharpdbg's Roslyn says it outright — *"The type or namespace name 'Linq' does not
      exist in the namespace 'System' (are you missing an assembly reference?)"*. `Collections`
      never uses LINQ, so the runtime never loads the assembly, and **a debugger cannot make it
      load without running code.** `extension_candidates` (`eval/binder.rs`) already scans every
      loaded module for `[Extension]`, deliberately unscoped by `using`; it is correct and it has
      nothing to find. **Therefore the LINQ half cannot be measured at all until a corpus project
      uses LINQ**, and that project is the first thing M5 builds, not the last.
    * **Two live gaps sit under M5 that have nothing to do with lambdas**, both measured above,
      both answered `500` by both oracles. `list.IndexOf(500)` refuses as an allocation — it
      reaches `EqualityComparer<int>.Default`, the same door as item 12's `dictis[...]`. And
      `list.BinarySearch(500)` dies on **`leave`**, so the interpreter's exception regions are
      still the stubs `EVALUATOR.md` §5's M0 line says they are. `leave` is not an exotic
      opcode: **C# lowers every `foreach` to try/finally**, and every LINQ operator body is a
      `foreach`. It is a hard prerequisite for the LINQ half and it is cheap to reach.

    **The mechanism for the lambda half, and it is smaller than it looks.** `List<T>.Find`,
    `FindIndex(int,int,Predicate<T>)`, `Exists` (`=> FindIndex(match) != -1`) and `TrueForAll`
    are plain `for` loops over `_items` calling `match(_items[i])`, with no allocation and no
    try/finally — read, do not re-derive: `refs/runtime/.../Collections/Generic/List.cs` lines
    505-560 and 1168. Everything those bodies need, the interpreter already has. The one thing
    missing is the call: `match(...)` is `callvirt instance bool Predicate<int>::Invoke(int32)`,
    and `Invoke` is runtime-provided with no IL, so it lands in `call_out` and is refused. The
    seam to route it through **already exists and was designed in M0**: `cil::Delegate` with its
    two variants, and `Memory::invoke_delegate`, whose engine implementation is one line
    (`"invoking a delegate from interpreted code is M5"`). Four pieces close it:

    1. **`Resolved::DelegateInvoke`**, the way `Resolved::ArrayAccessor` already answers "this
       token is an operation, not a body". Deciding that a token is `Invoke` on a
       `MulticastDelegate` subclass is the engine's job; `cil` stays ignorant, which is the rule
       `ArrayAccessor` was built under.
    2. **A `Value` for a lambda of ours.** A real delegate is already a `Value::Obj(Ref)` and
       becomes `Delegate::Object`; a lambda the user just typed has no object in the debuggee and
       needs a variant, on exactly the licence `Value::Str` and `Value::Boxed` are already
       held under — *"the debuggee has no such object, so this has no identity to compare and is
       never handed back live"*.
    3. **`invoke_delegate` in `eval/memory.rs`**: look the lambda up by index, bind its
       parameters to the argument values, evaluate its body with the existing binder. The
       binder's scope gains a stack of lambda-parameter frames; nothing else in name resolution
       moves.
    4. **Parameter types from the target type**, which is §8 question 2's one deferred clause
       ("no lambdas until M5"). `Predicate<int>::Invoke`'s signature says `v` is `int`; the body
       binds under that. **Where more than one candidate takes a different delegate type, refuse
       and name them** rather than run C#'s full anonymous-function inference (§12.6.3) — the
       corpus does not ask for it, and guessing here is the failure mode this project keeps
       refusing.

    **A real delegate costs no func-eval either, and the binding for it is already committed.**
    `ICorDebugDelegateObjectValue` — `GetTarget` and `GetFunction`, 2 slots — is already in
    `crates/icordebug/src/bindings.rs`, so `list.Find(existingPredicate)` needs **no
    `fetch_idl.py` regeneration and no pin bump**, the same finding M4 made about the interface
    table. Both oracles reach a delegate's target by func-evalling `Delegate.Method`; this reads
    it.

    **The LINQ half, staged, with the reason each stage waits.**

    * **A corpus project that uses LINQ**, because nothing above can be measured otherwise, and
      **it carries its own oracle**: have the program compute the answers into locals
      (`whereCount`, `firstOver`, `sumAll`) so all four arms read the expected value as ordinary
      data. Then `evaluate("nums.Where(n => n > 3).Count()")` is checkable against a number the
      *program* produced, not against a debugger. That is a stronger oracle than either arm and
      it costs one file.
    * **`leave` / `endfinally`**, measured as blocking already. Without them no `foreach` runs
      and no LINQ operator body can be entered.
    * **The mutable boxed enumerator.** `IEnumerable<T>.GetEnumerator()` on a `List<T>` is
      `new Enumerator(this)` returned as an interface — a value-type `newobj` (allowed) and a
      `box` (allowed), so it arrives as `Value::Boxed`. But `MoveNext` **mutates** it, and
      `Value::Boxed` has value semantics where the CLR has reference identity: `dup` deep-clones
      it (recorded in item 8 and unfixed). For an enumerator that is not a wrong value, it is a
      loop that never advances — a budget refusal at best and a wrong answer at worst. **Fix it
      before enumerating anything**, and write the arena test that separates the two.
    * **The eager operators first**: `Any`, `All`, `Count`, `First`, `Last`, `Sum`, `Min`, `Max`,
      `Contains`, `ElementAt`, `SequenceEqual`, `Aggregate` enumerate the source and allocate
      nothing. `Count()` on a `List<T>` does not even enumerate — it fast-paths to
      `ICollection<T>.Count`.
    * **The lazy operators refuse, and say why.** `Where`, `Select`, `OrderBy`, `ToList`,
      `ToArray`, `GroupBy` allocate an iterator or a result collection. The refusal should name
      the allocation the way item 12 taught: *which* type it would have had to build.

    **The one architectural question this brief does not answer, deliberately: an
    evaluator-owned heap.** A `Value::Local { ty, fields }` — the reference-type twin of
    `Value::Struct`, allocated in *our* process, never written to the debuggee, never handed back
    live — would unblock the lazy operators, `ToList`, `FindAll`, `ConvertAll`, `AsReadOnly`,
    `[DebuggerTypeProxy]` (M6), and the recorded M4 leftover `dict["literal"]`, whose whole
    problem is that "a string this evaluation built has no address". It is the natural
    continuation of the licence `Value::Str` and `Value::Boxed` already hold. It is also the
    largest change to the value model since M0, it introduces object identity questions the
    current model does not have, and it deserves its own §8-style question answered in
    `EVALUATOR.md` with the corpus rows that force it. **Do not let it ride along inside M5.**

    **What to read before writing code, and what not to bother reading.** The C# specification
    on anonymous function conversions (§10.7) and type inference (§12.6.3), ECMA-335 II.14.6 for
    delegates and why `Invoke` has no body, and — for how the vendor does it —
    **Roslyn's own ExpressionEvaluator** (`dotnet/roslyn`,
    `src/ExpressionEvaluator/CSharp/Source/ExpressionCompiler`), which is MIT and is what VS
    compiles watch expressions with. It is the reference implementation of this exact problem and
    it takes the opposite branch: compile the lambda into an injected assembly and run it.
    **`vsdbg` itself stays off limits** — `CLAUDE.md` says read its EULA before treating it as an
    oracle and do not decompile it under any reading; Roslyn's EE source is a different artefact
    and is public. `System.Linq`'s own source is **not** in `refs/runtime` — the sparse checkout
    is CoreLib plus `coreclr/debug` — so add `src/libraries/System.Linq` to `SPARSE` in
    `tools/get_runtime_src.py` when the LINQ half starts; the tool already re-fetches when the
    list widens (`current_sparse`).

    **Two notes that are not the design but will cost time if they are forgotten.** A bare
    lambda today is refused with the Phase 1 sentence, so M5 adds a **fifth** wrong clause to
    a sentence "Deliberately deferred" above already records as wrong in all four — the
    rewording item gets worse, not better, by waiting. And netcoredbg hands a user
    `NetCoreDbg.Evaluation+SyntaxKindNotImplementedException: Parameter not implemented!` for a
    lambda and a bare `error: 0xADDR` for `list.Sum()`: both are the ROADMAP §5 complaint
    exactly, both are new, and neither is filed upstream yet.


16. **Separate the platform from the CoreLib patch on the bare `E_FAIL`.** Found 2026-09-22 on the
    Mac (finding 1 at the top of this file). With item 12 naming the HRESULT, every static-read
    refusal in the macOS archive is a bare `E_FAIL` — 33 rows — where the Windows archive has
    `CORDBG_E_CLASS_NOT_LOADED` or gets past the read. Every non-Windows box runs CoreLib 10.0.1x
    and Windows runs 10.0.1, so nothing in the archives says whether the Unix ICorDebug or the
    patch is answering. **The measurement**: on the Windows box, install the 10.0.11 runtime
    beside 10.0.1, run `nc-evalarraysindexers`, `nc-evaluate` and `nc-exceptionbreakpoint` with
    the hexdbg arm, and read the HRESULT the refusal names. If it is still a CLR code the
    difference is the platform's and the `dictis[...]` platform entry can be re-noted from `gap`
    with the cause stated; if it is `E_FAIL` the difference is the patch's and the Mac's runtime
    is not at fault. Either way `runtime_pin.py` should say which CoreLib the engine's
    expectations were read against. Not code; a morning with a second runtime.
    **Measured 2026-09-25 on the Mac, the mirror of the measurement above:** runtime 10.0.1
    installed beside 10.0.11 in its own directory (`~/.dotnet-10.0.1`, `DOTNET_ROOT` for the
    hexdbg arm; the debuggee's CoreLib path in the DAP log is 10.0.1's), the three scenarios
    re-run with the hexdbg arm: **every static read still answers a bare `E_FAIL`**, and
    hexdbg's captures on 10.0.1 and 10.0.11 differ in no leaf but ten native handle
    addresses. The difference is the platform's, not the patch's; the 216 platform entries
    that cited this item are re-noted (verdict unchanged, `gap`). What is still open is the
    *why*: `CordbType::GetStaticFieldValue` → `Init` → the DAC's class lookup for the
    instantiation throws `CORDBG_E_CLASS_NOT_LOADED` when it is not loaded (Linux's answer;
    the Mac's bare `E_FAIL` is a less specific failure at the same stage), and why
    `EqualityComparer<int>` is loaded at this stop on Windows and on neither Unix box is not
    understood. That is the next measurement (16b), and it decides whether the dictionary
    indexer can ever answer on Unix.
    **16b, first experiment, the same evening:** the dictionary scenario re-run on the Mac
    with `DOTNET_ReadyToRun=0` in the debuggee's environment (the engine's child inherits
    ours). **The HRESULT changed: `CORDBG_E_STATIC_VAR_NOT_AVAILABLE` on all 19 spellings,
    no `E_FAIL` anywhere.** In `GetStaticFieldValue2` that code is the branch where the
    instantiation *was* found by the DAC and its static address is null ("type probably
    wasn't loaded yet" — the statics have no storage, so the class constructor has not run).
    So on this Mac: with CoreLib's precompiled code, `EqualityComparer<int>` is never loaded
    at the stop (`E_FAIL`, macOS's spelling of Linux's `CLASS_NOT_LOADED`); with everything
    JIT-compiled it is loaded but never initialised; on Windows it is loaded *and*
    initialised. A hypothesis, not measured: the code that runs `Dictionary<int,string>`'s
    lookup on Windows executes `EqualityComparer<int>.get_Default` for real (tier-0 code, or
    a precompiled body that does not devirtualise it), while the arm64 precompiled body
    devirtualises the comparer and never touches the type. **The discriminating measurement
    is the Windows box's, three minutes: run `nc-evalarraysindexers` with the hexdbg arm
    under `DOTNET_ReadyToRun=0` and read the HRESULT.** If Windows then says
    `STATIC_VAR_NOT_AVAILABLE` too, the whole difference is what each platform's CoreLib
    R2R image contains, and the dictionary indexer can answer on Unix only when the program
    itself has initialised the comparer — which the harness can then measure with a corpus
    row that reads `EqualityComparer<int>.Default` before the stop.
    **Measured 2026-09-30 on Windows: it did not.** Under `DOTNET_ReadyToRun=0` Windows still
    answers all 17 present-key spellings, so the R2R image is not the difference; something on
    the Windows side initialises the comparer before the stop. The top of this file has it.

**Deliberately deferred, with the reason.** The Phase 1 refusal sentence still says
"properties, method calls, operators and literals are Phase 3", and operators and literals
have not been Phase 3 since M1b — nor, as of M2a, have properties in an expression, nor, as
of M3a, do method calls stop being evaluated. **All four of its clauses are now wrong**, so
the sentence a user reads when an expression is refused describes an evaluator two
milestones out of date. Re-wording it is right and re-opens roughly 1,400
still-refused entries that are fingerprinted on it, so it wants a session where that
re-triage *is* the task, not one where it rides along with something else. **It gets more
wrong with every milestone, which is an argument for doing it sooner rather than later** —
the entries it re-opens do not multiply, but the sentence's wrongness is now what a user
reads.

Fan-out per §6 is allowed from here: M0 exists, so parser work, interpreter work and binder
work no longer collide.

**~~Still open, unchanged, and not Phase 3's~~ DONE 2026-09-19 (Mac): the linux platform axis
was never triaged until then; all three crossdiffs are green now, and the account is at the
top of this file.** As written on the day:
(win vs linux 22 pairings, osx vs linux 10, and win vs osx's `members` 26 and
`nc-srcbreakpointresolve` 2). ~~`captures-win.zip` is still owed to the Mac~~ **delivered
and unpacked as `captures-win-x64` on 2026-09-13**, and ~~the 56 stale `List<T>` index
entries in `nc-evalarraysindexers`~~ **went in that evening's prune (84 from that file),
which had the archive-no-older-than-the-engine precondition on all three platforms.**
The crossdiff itself is still untriaged — the prune is done, the platform axis is not.
**(Both are done as of 2026-09-19.)**

**Done 2026-09-12 (Windows, office, latest, second half): Phase 3's M0 — the skeleton — and
§8's seven design questions answered in writing. `cargo test` 96, from 47; difftest
untouched and unrun (nothing it measures changed).**

**Two new crates.** `crates/csharp-expr` is spans, tokens, the AST, diagnostics and a
**complete lexer** — literal suffixes kept as written (a suffixed literal has its own type,
which `set` already depends on), verbatim and interpolated strings, `?.` / `?[` / `??`, the
`$exception` pseudo-variables, non-ASCII identifiers, and *total* behaviour: it never panics,
never hangs, and reports rather than stopping, because a half-typed watch expression is the
normal case in a debugger. `crates/cil` is the `Memory` trait, the CLR stack types (III.1.1:
`int32` and `F` do not mix, and a test says so), the opcode decoder, the interpreter loop
with loads, stores, fields, statics, array length and indexing, arithmetic, comparisons,
branches and conversions, and `Budget`. **The piece that will keep paying is `Arena`**, an
in-process `Memory` whose recorded `call_outs` a test asserts is *empty* — which is how "this
needed no func-eval" becomes an assertion instead of a claim, and it is the whole argument of
Phase 3 in one line of test code.

**The parser's oracle is built and its corpus is harvested.** `tools/roslyn-oracle` is a
small C# tool (`SyntaxFactory.ParseExpression`, not `ParseText` — feeding a watch expression
to the full parser is what makes netcoredbg leak `error CS1519: Invalid token ''…` at a user)
that dumps Roslyn's tree as JSON Lines with spans converted to **UTF-8 byte offsets**, so the
Rust side never has to think about UTF-16. `difftest/tools/harvest_expressions.py` collects
every expression the suite asks — **1,222: 1,058 `evaluate`, 181 `set`, 3 conditions** — and
the oracle's reading of all of them is committed beside the corpus, so `cargo test` needs no
.NET SDK. **Roslyn refuses exactly three** (`array1[]`, `multi_array2[]`, `multi_array2[,]`,
all CS0443, all netcoredbg's own tests asking what an empty index does) and a test pins that
count, so a fourth has to be looked at rather than absorbed.

**§8 is answered, all seven, and question 4 was answered wrongly the first time.** The
upstream replies to our netcoredbg filings came back (see below) and one of them corrected
us. The answers, short: a struct on the stack is *our* copy and is never written back, which
makes netcoredbg#238 impossible for struct receivers by construction; a generic
`Instantiation` comes from the receiver's type, then explicit type arguments, then inference,
and a refusal rather than a guess if none settles; an unrun `.cctor` is **not** forced — we
read the raw storage, refuse where the type is not loaded, and carry `may_be_uninitialised`
on the engine API where metadata says a `.cctor` exists and the value reads as the default,
because nothing in ICorDebug distinguishes the two zeros; budgets are instructions, wall
clock, frames and stack, and running out is a refusal, never a partial value; `call_out` is
reachable only from the interpreter's own loop on the controller thread, because a func-eval
*is* a `Continue` and hard-won fact 1 applies; and `$returnValue` is a stepping item, not an
evaluator one, waiting on the scenario that asks for it (none does).

**The upstream replies to netcoredbg#238 and #239, both disputing, one of them right.** On
**#239** (a throwing `evaluate` answered `success: true` with the exception object as the
value) the maintainer answered "Please, use MS C# debuggers as reference" and quoted vsdbg
returning `success: true`. He is right about that half and our headline was too strong. His
own reference answers the other half against him: vsdbg's result reads `'Bcd(5,6)' threw an
exception of type 'System.Exception'` with `presentationHint.attributes: ["failedEvaluation"]`
and the exception behind a `variablesReference`; sharpdbg's reads `error: Evaluation threw
System.IndexOutOfRangeException` with the same hint; netcoredbg's reads
`{System.IndexOutOfRangeException}` and carries **no `presentationHint` field at all**, which
was checked on the raw DAP wire rather than in a capture, because the capture does not record
that field and the claim is about that field. **Three of four implementations signal it, and
netcoredbg is one field away** - it already hands the exception back expandably. So the
52-entry verdict stands and its note needs re-wording to say what the gap actually is — and
**our own engine is wrong here too**: `sinull[0]` is a real `NullReferenceException` from a
real read that hexdbg reports as if it had declined. The rule now recorded: a *refusal* is
`success: false` with a reason; a *throw* follows vsdbg. On **#238** (expanding an exception
runs its lazy getters and mutates it) the reply is "This is proper behaviour in case user
manually inspect `$exception` object" — a design position, not a correction, and it does not
reach the measured part: the mutation happens on a plain `variables` expansion, it persists
in the debuggee, and two consecutive expansions of the same object disagree. Recorded as
disputed. **Neither issue gets a reply: decided 2026-09-12, and it is a standing decision,
not an oversight.** A follow-up on #239 was drafted (netcoredbg sends no `presentationHint`
at all, so it is one field from vsdbg's behaviour) and deliberately not posted. The reports
are filed, the evidence is in this repo, and the value of filing was attribution rather than
persuasion: a `gap` on netcoredbg is citable now. Arguing a maintainer out of a design
position he has stated is not what the harness is for, and nothing downstream of ours waits
on his answer. **Do not re-open this in a later session** — if the behaviour changes upstream,
the value-keyed adjudications re-open by themselves, which is the mechanism that is supposed
to notice.

**Next:** M1, the parser, complete to the expression grammar and oracle-green over the
corpus, then `condition.rs` and `eval.rs` switch to it with Phase 1 behaviour unchanged. Note
from the survey below: M1 as §5 specified it is *parser only*, but the 1,000 entries counted
against it close on parsing **plus primitive evaluation** (`true && false`, `"test" + ""`,
`+10.5m`) — fold that in, and note that `decimal` has no Rust primitive behind it, so
`10.5m` needs a small decimal type that M1 has to build. Fan-out per §6 is allowed from here.

**Done 2026-09-12 (Windows, office, first half): Phase 3's kick-off item 1, the backlog counted
by expression kind, and it moved one number that had been an assumption.**
`difftest/tools/survey_evaluator_gaps.py` (new, read-only, 17 controls of its own under
`--self-test`) breaks the 2,517-entry evaluator class down and adds the property and
func-eval classes recorded under ten other notes, so the table is Phase 3's whole backlog:
**M1 parser 1,000 / M2 properties 436 / M3 methods 767 / M4 indexers 697 / M6 98**, plus 35
in the unrun-`.cctor` question and 1,127 in 43 classes that are not Phase 3's to close.
Written into `hexdbg/EVALUATOR.md` §5 and `difftest/README.md` "The evaluator backlog,
counted by expression kind".

**Three things it says, none of them obvious before the count.** (1) **The parser alone is
the largest slice** -- 1,000 entries, 251 expressions, refused on their *shape* before any
member lookup, and not one of them needs a debuggee call: `true && false`, `-decimalUnary`,
`sizeof(int)`, `a?.b`, and every whitespace variant of an index the engine already answers.
M1 is a quarter of the recorded work, not a prelude to it. (2) **M4's lead over M2 is one
test's spacing variants**: 688 of its 697 are `nc-evalarraysindexers` asking the same
handful of indexers under a dozen spellings each. (3) **`EVALUATOR.md` said properties would
be the largest slice; they are the smallest of the three.** The order stays M2 -> M3 -> M4,
now for a stated reason rather than a guess: an indexer *is* a property getter that takes
arguments, so M4 is M2's getter interpretation plus M3's overload resolution.

**The survey classifies from the captures, never from the notes, and that is what makes it
worth keeping.** A note is a judgement from the day it was written and can go stale while
its entry still matches; the engine's own refusal message names the missing feature exactly.
Running it that way found **56 stale entries (14 expressions)**: `List<T>` indexing has been
answered since `5c8b029` and those entries still carry the refusal -- the record-quality item
2026-09-06 left behind, now measured. `python -m difftest.stale captures-win --only
nc-evalarraysindexers` agrees and counts 84 stale in that file. **Not pruned**: only the
Windows archive is current, and pruning against an archive older than the engine is the
recorded trap. Re-triage that scenario, or prune after the Mac re-dumps.

**Next, in order:** kick-off item 2, answer `EVALUATOR.md` §8's seven questions in writing
(question 3, the unrun `.cctor`, already has its 35 entries measured); then item 3, M0 -- the
`csharp-expr` and `cil` crates with their public types, the `Memory` trait, the arena
`Memory`, `tools/roslyn-oracle/` and the parser corpus, suite untouched and green. Fan-out
only after M0. Still open from before and unchanged: the linux platform axis has never been
triaged (win vs linux 22 pairings, osx vs linux 10, win vs osx's `members` 26 and
`nc-srcbreakpointresolve` 2). (`captures-win.zip` reached the Mac on 2026-09-13 and the
three-platform prune is done; the axis triage is not.)

**Done 2026-09-10 (Windows, office, latest): the two machines' branches merged, the
Windows archive refreshed and re-packed, the first three-archive crossdiff and stale
report this box has ever been able to run, `SortedList<K,V>` in the collections table, and
the object-level `Raw View` measured off the list.**

**The merge (`f3e8504`).** Both sides had four unpushed commits off `d917351`: the Mac's
platform-axis half, and the Phase 2 view work, which had never left this box. The three
conflicted adjudication files merged **three ways per entry, never by taking a side**, and
the two sides turned out complementary: every entry the Mac pruned sits on a path whose
fingerprint Phase 2 moved, so the result is Windows' additions plus the Mac's prunes
(`asynciter` 70 to 71, `basics` 90 to 90, `collections` 89 to 97). No entry was edited on
both sides. `generics` auto-merged and git's textual result was checked against a computed
three-way merge and matched exactly. **Adjudication JSON is written with
`json.dumps(indent=2, sort_keys=True, ensure_ascii=True)` plus a trailing newline**, which
round-trips all 53 files byte for byte, so a script may safely rewrite one. Post-merge run:
37 scenarios, four arms, all green, zero untriaged.

**`captures-win` refreshed and re-packed (13:41), and it is the one to carry.** The old
Sep 5 archive is kept as `captures-win-2026-09-05` so today's crossdiff stays reproducible.
The new one is 37 scenarios from today's engine, so it is **the first archive anywhere that
has `views`** and the post-`5c8b029` evaluator. Dumped in **batches of 8**, per the recorded
OOM kill on a single 34-scenario process; all five batches green.

**The stale report over archives older than the engine is a trap, and it nearly cost the
Phase 2 judgements.** Run over the three Sep-5-engine archives it said **94 stale**, of
which about 68 were the 2026-09-06 collection-view entries: live here, and invisible from
every archive that predates them. `--prune` at that moment would have deleted the
judgements the merge had just landed. This is the same trap the Mac wrote up on 09-09 from
the other side. **Rule: never prune against an archive older than the engine that recorded
the entries.** After the refresh the same report said 26. Pruned: **20 in `views`** (the
"evaluator cannot index a collection" gap, closed by `5c8b029`, verified against today's
capture, `few[2]` is 3 and `big[999]` is 999) and **3 in `shapes`** (pre-`DebuggerBrowsable`
variants; the `bag` divergence is still live at new values and already recorded). **Held
deliberately: the 3 `threads` entries**, value-unstable sharpdbg race variants, where
pruning buys a clean report and pays for it in re-triage churn. The report now says 3.

**~~The linux platform axis has never been triaged, and that is the next platform work.~~
DONE 2026-09-19 (Mac); what follows is the brief as it stood.**
Every recorded platform *entry* is `win32-AMD64 vs darwin-arm64`; not one names a
linux-aarch64 pairing (the address-noise *rules* do apply). The Mac's 09-09 linux work was
the arm-vs-arm suite in the container, a different question. The three crossdiffs, 144
pairings each: **win vs osx** is nearly green, the residue being `members` (26) and
`nc-srcbreakpointresolve` (2 per arm), both scenarios the Mac first dumped on 09-09;
**win vs linux** 22 pairings untriaged; **osx vs linux** 10. Per-class work, smallest first
(`nc-srcbreakpointresolve`), not a bulk accept. Note that `captures-win` is now newer than
the other two archives, so until the Mac re-dumps from this engine a crossdiff will show
the collection-view paths as platform differences when they are engine-version differences;
use `captures-win-2026-09-05` for a same-generation comparison in the meantime.

**Then two Phase 2 items, one of which did not exist.** The object-level `Raw View` was
measured before it was built, and it would not have given `Shapes.Bag` its children:
sharpdbg's `Raw View` honours `Never` exactly as its expansion does (`bag`'s holds only
`Count`, `mixed`'s only `Also`) and is the escape from a `[DebuggerTypeProxy]`, which
hexdbg does not present. `Bag` is a leaf because `Count` is a property and `Total` lives on
a proxy, both Phase 3; the item is struck, the two `shapes` notes corrected, verdicts
unchanged. Its backlog had been counted as 147 entries; 145 were the collection-view
class, where netcoredbg is the gap — **count the class before building the feature.**
**`SortedList<K,V>` is in the table** (`Layout::Parallel`): `corpus/Views` gained an
eighteenth local, declared last so the others keep their indices; netcoredbg's raw
expansion gave `keys`/`values`/`_size`, and the corpus's removal gave the trap — `values`
keeps the shifted-out `3` past `_size` against a null key — which
`collections::parallel_index` and its test refuse to read. Nine divergences under the
notes `dict` already carries, three more in `nc-evalarraysindexers` whose `slist` the
ported corpus had all along, the `breakpoints[0].line` entry re-keyed to 124/118,
`cargo test` 47, 37 scenarios green (netcoredbg's net9.0 arm hung once on `asynciter` in
the batch run, green solo, the recorded batch-of-eight flake), `captures-win` re-dumped
and re-packed again.
**The backlog, counted:** 4,232 gap entries on hexdbg pairings; 2,517 in one class, the
Phase 1 evaluator's limits; ~1,305 more mention func-eval. Phase 2's remaining items are
small next to that, and the `Static members` node (~331) is entangled with property gaps
at the same paths. And a large share of the 4,232 are gaps on **netcoredbg** with nothing
filed upstream, against sharpdbg's nine: the exception-mutating property func-evals (309),
empty refusal messages (280), `error: 0xADDR` diagnostics (~185), a throwing expression
reported as a successful evaluation (52). **netcoredbg filed the same evening, netcoredbg#238 to #250**, thirteen causes out of the
50 recorded classes where it is the arm at fault, the mutation bug first, repros on its own
test-suite programs, wire text quoted (README "Reported upstream"). **And Phase 3 is decided: Rust, plan written, kick-off 2026-09-11.** `hexdbg/EVALUATOR.md`
is the plan: a Rust expression parser diffed against Roslyn as an offline oracle, a binder
over the metadata already read, a Rust CIL interpreter over a `Memory` trait the engine
implements on ICorDebug, running only methods that already exist in the debuggee, with
func-eval as the fallback; the user's expression walked as our own AST, so nothing is
compiled and Roslyn is never needed at runtime. Two new workspace crates, `csharp-expr`
and `cil`, to be published on their own once the trait stops moving. **Fan-out only after
the M0 skeleton exists.** The kick-off checklist is §9 of that file; its first item is a
read-only breakdown of the 2,517 by expression kind so M2–M4's order is chosen by count.
README "The `Raw View` that was not the fix, and `SortedList<K,V>`".

**Done 2026-09-09 (Mac, evening): the Mac's half of the platform triage, the
stale prune, and a DAP transcript switch.** hexdbg rebuilt here from the Sep 5 source
(`cargo test` 37) and the whole suite re-dumped to `captures-osx-arm64` (36 scenarios,
four arms, 35 green, one untriaged and judged: the `threads` thread-count race caught
netcoredbg/net10.0 on the four-thread side under the sharpdbg pairing, `flaky`, and the
same under the netcoredbg platform pairing). **The re-packed `captures-win.zip` of Sep 5
has still not been carried here**, so the Windows archive on this box is the Sep 4 one;
the first stale report of the day said 888 for that reason alone (Windows' Sep 5 entries
for values `$exception`, `DebuggerDisplay` and `DebuggerBrowsable` moved, invisible from
an older archive), and the re-dump brought it back to the Sep 5 list. `nc-nojmcasyncstepping`
run twice more: sharpdbg's step 1 lands in `AsyncTaskMethodBuilder.Create()` every time
here, `Object..ctor()` twice on Windows, so **the 19 are `expected` under the platform
pairing** (`scenarios/adjudications/platform/nc-nojmcasyncstepping.json`, 58 entries).
**108 stale entries pruned** over the three archives, `--only` the seven scenarios the
Sep 5 report listed, verified by re-diffing each from every archive and a live `stepping`
run; `threads` (2, recorded on Windows from a shape the Sep 4 archive lacks) not pruned
until the zip is here. The three scenarios only `captures-win` held ran here into the
archive, green. New: `DIFFTEST_DAP_LOG=DIR` writes every arm's raw DAP exchange, natively
and through `ci_local.py --docker`. **Then the linux-arm64 row, refreshed in the container
with the transcript on: 36 scenarios, 35 green, one judged from the dump (a continuation
dispatched vs inline at `stepping`'s two post-await stops, `flaky`; sharpdbg's
`[Native to Managed Transition]` bottom frame, `gap`). sharpdbg's stack-less stops on
Linux did not reproduce at all** (0 anywhere, against 92 of 131 on Sep 2, same pin), so
the upstream report is not filed and that class's 270 entries were the only ones left
stale over three archives and are pruned; `captures-linux-arm64-2026-09-02.zip` keeps the
run that saw it. `captures-osx-arm64.zip` (21:03) and `captures-linux-arm64.zip` (21:42)
re-packed. README "The platform axis, the Mac's half". Controls 160.

**Done 2026-09-06 (Windows, office): §4C's collection and dictionary views, with the
`Raw View` node under them.** `corpus/Views` and `scenarios/views.json`, seventeen locals,
one per question the shape of a view has to answer, measured on both oracles first as
usual. **netcoredbg has no view at all**; **sharpdbg views everything** — including the
tree-backed types, through its IL interpreter running each type's `[DebuggerTypeProxy]` —
and gets every hard case right, so it was the reference. hexdbg
(`engine/src/collections.rs`, eight unit tests) covers the array-backed BCL layouts:
`List<T>`, `Stack<T>` (reversed), `Queue<T>` (a circular buffer read from its head),
`HashSet<T>` and `Dictionary<K,V>` (entry arrays with holes), and `Collection<T>`, which is
not a collection itself but wraps a `List<T>` — that last one is how `ObservableCollection`
works, and it is resolved by walking the type hierarchy. **Three decisions worth not
re-litigating.** (1) It is a **hardcoded table, deliberately**, because the general
mechanism is `[DebuggerTypeProxy]` and 2026-09-05 measured that into Phase 3; it recognises
**by type identity, never duck-typing**, and **falls back to the raw expansion** whenever
the fields are not where it expects, so a future BCL that moves one degrades rather than
lying. `LinkedList`, `SortedDictionary` and `SortedSet` are deliberately absent and are in
the corpus so the fallback is *measured*. (2) It **pages the DAP way** — `indexedVariables`
plus a `start`/`count` window, elements indexed and `Raw View` named — rather than
bucketing into `[0..99]` as sharpdbg does, which is a pre-DAP VS presentation. (3) A
**dictionary child is named by its key** and valued by its value, as
`DebugViewDictionaryItem`'s own display asks; sharpdbg folds both into the value, the same
`Name =` defect already recorded against it. **Two layout facts had to be measured and both
would have been wrong from memory:** the two entry types spell their fields differently
(`Dictionary.Entry` lowercase `next`/`key`/`value`, `HashSet.Entry` capitalised
`Next`/`Value` with an `int` hash), and — written the wrong way round first and caught by
the corpus — **a freed entry's `next` is -2, not -3**, because it holds
`StartOfFreeList - freeList` and `freeList` is -1 until something is freed. Taking -3 as
the boundary lets the first hole through, and it is a *plausible* hole: `Remove` clears a
reference key, so it reads as a real element with a null key and the removed value. Live is
`next >= -1`, the rule the BCL's own enumerator uses. **A ninth sharpdbg defect** (still
unfiled, nine now): a dictionary view `ToString()`s its values, so `Dictionary<string,
Point>` lists `[origin] = Views.Point` where the same `Point` in a list renders `(1, 2)`.
**One hexdbg bug the corpus found on the way, fixed:** the accessor lookup behind
`[DebuggerDisplay]`'s "needs func-eval vs no such member" test walked base types through the
metadata `extends` token and stopped at a **generic** base (a TypeSpec, not a TypeDef), so
an inherited `Count` read as "no such member" and put `<error: …>` in the value instead of
falling back to `{Ns.Type}`; seen on `ObservableCollection<int>` and `SortedDictionary`'s
inner `TreeSet<T>`. Also: **`setVariable` goes through the view's own paths**
(`values::view_child_source`), because element `[2]` is a slot of a backing array and not
even slot 2 once a queue has wrapped — asking the collection for a field named `[2]` could
succeed against the wrong thing. **A dictionary child is key-named only when the key renders
as a scalar**, and the rest of the suite is what forced that: `nc-evalarraysindexers` has a
`Dictionary<MyInt, MyString>`, an object key renders `{Ns.MyInt}` for *every* entry, and DAP
addresses a child by name — five identically-named children mean a `setVariable` on the
third writes the first. A non-scalar key falls back to `[i]`; the rule is by key *type* so
naming does not shift as contents change. **`SortedList<K,V>` is a deliberate omission** —
array-backed, but as *parallel* `keys`/`values` arrays, a variant the table does not have
yet, so it falls back. 174 divergences under the new scenario, all adjudicated
(63 sharpdbg: 2 `expected`, 61 `gap`; 111 hexdbg: 3 `expected`, 108 `gap`), and **86 more
across nine other scenarios** — the same cause reaching collections already in their corpora
— recorded under one note. `cargo test` 45.
README "Collection views, and the `Raw View` node". **Not closed by this, despite the
name:** `Shapes.Bag` is still a leaf — though 2026-09-10 measured that an object-level
`Raw View` would not have closed it either; it needs the proxy, Phase 3 (top of this file). **And then the evaluator, straight after, because the view
had made it cheap: `list.Count` and `list[2]` now evaluate without a func-eval.** `Count`
applies to every layout; **positional indexing applies only to `List<T>`**, and that is the
whole of the care — `d[0]` on a `Dictionary<int, string>` is C# for *the value under key 0*,
not the first entry, and `Stack`/`Queue`/`HashSet` have no indexer at all, so those still
refuse. The view still presents all of them as `[0]`, `[1]`, …; presentation of position and
expression syntax are different questions. `nc-evalarraysindexers` checked it against the
real thing and says two useful things: **in range the arms now agree** (`lists[4]` is
`"four"` on both, so the view's index gives the same answer as netcoredbg's actual `get_Item`
func-eval — the closest thing to a proof the layout reading is right), and out of range
hexdbg answers `success:false` with the C# message where **netcoredbg calls the throw a
successful evaluation whose value is `{ArgumentOutOfRangeException}`** (the recorded 52-path
finding, met from a new direction). **`dict["c"]` is deliberately not done and is not the
freebie it looks:** matching on the rendered key breaks under a custom comparer —
`StringComparer.OrdinalIgnoreCase` makes C# find `d["C"]` where a text match does not, so
the lookup would be *incorrectly refused* — and detecting the default comparer is not simple
(`_comparer` is non-null even by default for string keys). One record-quality item left
behind: `nc-evalarraysindexers`'s `.success`/`.result`/`.type` entries for `List<T>` index
paths still match by value, so they did not re-open, but **their note now gives the wrong
reason** (it says hexdbg refuses the indexer). Re-note them next time that scenario is
triaged.

**A note on this session's runs:** a CPU-heavy research job was running on this box
throughout, so the suite was re-run **excluding `threads`, `nc-asyncstepping` and
`nc-breakpointwithoutstop`** — the three that are load-sensitive by construction (the first
two are already recorded `flaky`; the third sends its breakpoint after a fixed delay with
nothing stopped). Those three need a re-run on a quiet machine before the suite is called
green end to end. The other **35 are green** (34 plus `nc-threads`, which an over-broad
exclusion pattern — `threads.json` also matches `nc-threads.json` — dropped from the batches
and which was then run on its own), but in **batches rather than one process**: a single
34-scenario run was killed by the OS for low memory, which is a fact about the box that day
and not about the harness. **Rebuilding hexdbg invalidates a run in flight**, since the
harness prefers `target/release`; one run had to be discarded for that.

**`stepping` reported untriaged once in that batched run and was green on four consecutive
re-runs. That is the recorded async-continuation race behaving exactly as designed, not a
new finding.** `scenarios/adjudications/stepping.json`'s two `flaky` rules quarantine the
frame *names* below an async continuation (netcoredbg/net10 resuming inline, 12 frames,
against net9 on a thread-pool worker, 5) and say in their own note that they deliberately do
**not** cover the frame-*count* divergence, because a name pattern cannot express it: "when
the race hits, that still surfaces once per affected stop… make it visible exactly once
rather than hide it." The same note records it as load-sensitive and seen only inside
multi-scenario runs, with solo runs green — which is precisely what happened here. Nothing
recorded, nothing to record. One process note all the same: that batch's output was filtered
to summary lines, so the pairing could not be confirmed after the fact. **Capture full
output before re-running a suspected flake.**

**Done 2026-09-05 (Windows, office, latest): `DebuggerBrowsable`, and the measurement
that says `DebuggerTypeProxy` is Phase 3.** §4C's other two attributes, through a corpus
program and scenario of their own again (`corpus/Members`, `scenarios/members.json`,
fifteen locals). **They are not the same kind of work:** `Browsable` is metadata plus
presentation, while a **`TypeProxy`'s members are computed by user code**, so honouring it
means constructing the proxy in the debuggee and reading it — a func-eval, Phase 3.
hexdbg implements the first (`engine/src/browsable.rs`, three unit tests): `Never` hides a
field, a static and a base class's field, with the `namedVariables` count computed by the
same walk; `RootHidden` splices in the member's children — an array's elements **or an
object's fields, where sharpdbg does only the array** — keeping each lifted child's path
running through the hidden member so a re-read after a `setVariable` still resolves, and
stopping at four deep because such a chain is legal and can cycle. **A recorded baseline
needed correcting: netcoredbg honours `DebuggerBrowsable` on a *property* and not on a
field**, so 2026-08-30's "netcoredbg honours none of the three" is true of `Bag.Hidden`,
which is a field, and not of a `Never` property; that half never diverges, so only a
corpus built to ask could find it. **Two more sharpdbg defects** (eight now, all unfiled):
`RootHidden` does not lift an object, and **a proxy whose constructor throws expands into
the thrown exception's twenty-six members** with the real one under `Raw View`, so the
value looks like an exception and nothing says the presentation failed. **The trap this
cost the most care:** the C# compiler emits `[DebuggerBrowsable(Never)]` on the backing
field of *every* auto-property, so hiding `Never` fields naively deletes every
auto-property from the output. hexdbg reads the attribute the author put on the *property*
for a backing field and ignores the compiler's on the field. Its second half, a primary
constructor's `<seed>P` capture, has no property to fall back to and was settled by
measurement: **all three arms hide it**, the oracles surfacing the value through a
property instead, so hexdbg hiding it is right and only the property is missing (the Phase
1 gap). One cost recorded rather than hidden: `Shapes.Bag`'s only field is its `Never` one,
so hexdbg reports `Bag` as a leaf — right by the attribute, but there is no `Raw View` to
reach a hidden member through yet. 53 divergences under the new scenario, all adjudicated
(31 sharpdbg, 22 hexdbg); two more paths in `shapes` and six in `stepping`. `cargo test`
37; controls 160; 36 scenarios, four arms, **all green live**; `captures-win` re-dumped
whole again and **`captures-win.zip` re-packed. Tell the right zip by content, not by
clock time: the one to carry is the one that has a `members/` directory in it.** README
"`DebuggerBrowsable` and `DebuggerTypeProxy`". Still open on §4C: the proxy (Phase 3), a
`Raw View` node, collection views.

**Done 2026-09-05 (Windows, office, evening): Phase 2's `DebuggerDisplay`, measured shape
by shape before it was written.** `corpus/Shapes` has carried one annotated type since
§6.2 and only ever asked whether an arm honours the attribute; the question this time was
*how*, so the surface got a corpus program and scenario of its own — `corpus/Display`,
`scenarios/display.json`, seventeen locals, one shape each (`,nq`, escaped braces, an
empty string, a fragment naming nothing, fragments needing a call, inheritance,
`Name`/`Type`, a generic, a self-reference, a struct, displayed array and list elements).
**sharpdbg is the only arm that honours it, so it was run first as the reference and
netcoredbg is the control**, rendering `{Ns.Type}` for all seventeen. **Five sharpdbg
defects came out of that table, all reverse-direction:** a string fragment is never quoted
(so `,nq`, whose whole meaning is *no quotes*, is a no-op and a quoted string cannot be
asked for); `\{`/`\}`, the documented escape, fail the whole value; a fragment naming
nothing replaces the whole value rather than its own place; a null on a fragment's member
path throws a `NullReferenceException` out of the display; `Name =` is folded into the
*value* (`renamed = 11`) and `Type =` dropped. A sixth is invisible to the differ because
it makes both oracles agree by accident: **sharpdbg ignores the attribute's inheritance**,
though it is `Inherited = true`. **hexdbg** (`engine/src/display.rs`, five unit tests)
quotes unless `,nq`, honours the escapes, walks base types, composes — a fragment holding
an object is rendered by *that* object's display, `box of 1 EUR` — and terminates by not
re-entering a type already on the render stack (`cycle {Display.Cycle}`), with a depth cap
of four behind it; `Type =` names the type column and `Name =` is deliberately not applied
to a variable's name. **The load-bearing rule is what happens when a fragment will not
evaluate:** a failure about the *program* (no such member, a null) puts `<error: …>` in
that fragment's place and the rest still renders; a fragment needing func-eval (a property
body, a method call — Phase 3) abandons the display and falls back to `{Ns.Type}`, because
without that every `List<T>` in every scope would have read a Phase 3 notice — CoreLib's
own display for it is `Count = {Count}`. Those locals therefore agree with netcoredbg
today and re-open when func-eval lands. 90 divergences under the new scenario, all
adjudicated (54 sharpdbg: 4 `expected`, 50 `gap`; 36 hexdbg: 7 `expected`, 29 `gap`);
elsewhere in the suite it moved exactly two values, both `Shapes.Money`. **Also: the
`threads` scenario raced.** The debuggee sometimes has one extra unnamed runtime thread
alive at `both_waiting`, so an arm reports 4 and the sorted name list shifts — 2 of 8
arm-runs, once on hexdbg inside the full suite and once on netcoredbg/net10.0 standalone,
three standalone runs clean, so it is load-sensitive and debuggee-side, landing on
whichever arm loses the toss. Recorded `flaky` as entries, not a rule, so an unseen shape
re-opens. `cargo test` 33; controls 160; 35 scenarios, four arms, **all green live**;
README "`DebuggerDisplay`". `captures-win` re-dumped whole from this run and
`captures-win.zip` re-packed.
Not done on this surface: `DebuggerTypeProxy`, `DebuggerBrowsable`, and every fragment
that needs a call.

**Done 2026-09-05 (Windows, office, afternoon): Phase 2 started with `$exception`.** hexdbg
lists the thread's current exception first in `Locals` at every exception stop and
inside a catch, as netcoredbg does; the 56 `gap` entries that said it did not went stale
on the first run and were pruned; `graphs`, `nc-exceptionbreakpoint`,
`nc-nojmcexceptionbreakpoint` and `nc-unhandledexception` green live, stop for stop. 828
divergences replaced them on the hexdbg pairing, nearly all unmasked instances of the
known Phase 1 / naming / paging classes under the exception locals the differ had never
descended into. **One new finding, on netcoredbg: its property func-evals mutate the
exception it shows** (`Source`, `Data`, `TargetSite` fill `_source`, `_data`,
`_exceptionMethod`), recorded as `gap` on netcoredbg, 309 entries. README "Phase 2
begins: `$exception`". Not done: `$exception` in `evaluate`; next Phase 2 items are
`DebuggerDisplay` (ROADMAP's first choice), collection views, `Static members`.

**Done 2026-09-05 (Windows, office, later): source path resolution is a captured
surface, `VSCodeTestSrcBreakpointResolve` is ported (26 of 28), and hexdbg binds a line
the way netcoredbg does.** A breakpoint entry may carry `path`, a spelling sent verbatim
as the request's `source.path` (`../Program.cs`, `Dir/folder/../Program.cs`,
`wrong_folder/Program.cs`, a per-platform dict for `PROGRAM.CS`); one `setBreakpoints`
per spelling, answers carrying the `path` asked under and the `source` bound to; a
frame's `source` is project-relative, so the trap file `folder/Program.cs` is told apart;
the normaliser folds only absolute and here-relative paths and leaves `path` fields
alone. The porter carries extra `.cs` files, merges `if (isWindows)` branches, and turns
`AddManualBreakpoint` line numbers into `manual_N` markers before the strip; the four
existing breakpoint-script ports re-port byte-identical. `nc-srcbreakpointresolve`:
4 initial breakpoints, 9 re-sends, 47 markers, run to exit. **netcoredbg: the upstream
chain, 33 stops, every spelling resolved.** **sharpdbg: binds every breakpoint, even by
the right absolute path, into `folder/Program.cs` (matches by file name, first wins) and
stops once per breakpoint id at that one location: four stops, `gap`, for the upstream
report** (probe kept in the session scratchpad; the README section has the facts).
**hexdbg: two engine changes.** `ppdb::resolve_document` is netcoredbg's spelling rule
behind every bind, the answer names the bound document; and `resolve_line` bound a line
into every method with code on it (a statement and the lambda starting on it both
stopped; a blank line inside a delegate bound to the enclosing call), 41 stops against
33, now netcoredbg's one-method-per-line rule, landing for landing. 89 divergences on
hexdbg in five known classes, 8 on sharpdbg. `cargo test` 28; controls 160; 34
scenarios; `captures-win` has the new scenario and is re-packed, the Mac archive does
not yet. README "Source path resolution". Still open from the porter: the one-stop
fallback; an emptied spelled document's re-send is not sent.

**Done 2026-09-05 (Windows, office): the platform axis triaged, class by class.** The
Mac's `captures-osx-arm64.zip` unzipped beside `captures-win`; the local crossdiff
reproduced the morning's report line for line. Two harness defects came out of it first:
`crossdiff --accept` had never run for real (it died on a missing attribute and passed
`--accept-only` as a string; it takes `run.py`'s whole flag set now), and the CRLF fold
missed netcoredbg's *escaped* rendering (`\r\n` became `/r/n` under the separator fold
first): 48 of the 594 were that spelling. Fixed, with a loaded dump re-normalised under
today's rules; `graphs` and `nc-exceptionbreakpoint` re-captured on Windows because the
old spelling could not be re-normalised, the two Windows-only CRLF fingerprints pruned and
**`captures-win.zip` re-packed (10:00), to be carried to the Mac.** Then the judgements,
the first contents of `scenarios/adjudications/platform/`: seven hand-written rules for
address noise (444 of the 548 divergences), Windows-only Watson state `expected`,
sharpdbg's decompiled CoreLib lines `expected` as the patch axis (10.0.1 here, 10.0.11
there; `_meta.json` records the runtimes from now on and `crossdiff` says when they
differ), netcoredbg's missing pool-thread frame on macOS `gap`, sharpdbg's platform-
dependent thread list `gap`, and sharpdbg's async-void step-over `flaky`: **a second
Windows run of `nc-asyncstepping` produced the Mac's shape**, so that one is a race.
`nc-nojmcasyncstepping`'s second run was identical, so its step-1 landing (19 entries,
`Object..ctor()` here, `AsyncTaskMethodBuilder.Create()` on the Mac) is deliberately
still untriaged until the Mac has run it twice. A marker is now attributed only inside
the scenario's own source file (the Mac's step 1 read as landing on `test_attr_func2`
because a CoreLib frame sat at line 31). Report: `difftest/crossdiff-win-vs-osx-2026-09-05-triaged.txt`;
write-up: README "The platform axis, triaged". Controls 149. The stale prune still waits
for the Linux archive, which is on the Mac.

**Done 2026-09-05 (Mac, morning, 30 minutes): the platform axis ran on real archives
from two machines, for the first time.** `captures-win` (Sep 4) unzipped beside
`captures-osx-arm64`; the first crossdiff was mostly archive skew (the Mac half was Sep 2,
before five re-ports and the marker/threads/attach knobs), so hexdbg was rebuilt here from
the Sep 4 source (`cargo test` 27), the full suite re-dumped (33 scenarios, four arms, 32
green; `nc-exceptionbreakpoint` needed one twin entry, sharpdbg's one-frame exception
`StackTrace`, because the Windows fingerprint carries CRLF and the Mac value LF) and the
archive re-packed to `captures-osx-arm64.zip`. **The second crossdiff is the real one:**
`difftest/crossdiff-win-vs-osx-2026-09-05.txt`, 132 pairings, 25 with untriaged platform
divergences, none triaged that morning because each is its own class (**triaged the same
day on Windows, see above**). Read by class:
* Address noise: `_ipForWatsonBuckets`, `_stackTrace` bytes, `_methodPtr`, `m_handle`,
  `m_cache`, `nullable_dt1`/`nullable_guid` (DateTime.Now, a fresh Guid). Needs a rule
  under the platform pairing, not entries: the values never repeat.
* `_watsonBuckets`/`SerializationWatsonBuckets` type and value: Windows-only runtime
  state, null elsewhere. `expected`, one entry class.
* Exception `StackTrace` strings: CRLF vs LF. `expected`.
* CoreLib frame line/column (Dispatch, StartCallback, WorkerThreadStart, RunInternal):
  most likely different 10.0.x patch runtimes on the two boxes; check the versions before
  judging. The Mac has 10.0.11 and 9.0.19.
* netcoredbg's pool-thread frame count in `nc-asyncstepping` (11 vs 10): the known
  control from README "hexdbg on macOS/arm64". It showed up as predicted.
* **Three sharpdbg findings, platform-dependent behaviour, worth the upstream report:**
  `threads`/`nc-threads` list one fewer thread on macOS and the stopping thread is
  "Main Thread" here but "<No Name>" on Windows (its naming is by managed id, see the
  drafted report); `nc-asyncstepping` takes one extra `step` on macOS before the
  `test_async_void3` breakpoint (line 73 then 74) where Windows lands on it directly, and
  then Windows exits where the Mac has a stop left; `nc-nojmcasyncstepping` step 1 lands
  in a different frame on each platform (Object..ctor on Windows,
  AsyncTaskMethodBuilder.Create here) with the rest of the stack shifted. Whether those two
  are races needs a second run on each side before recording anything.

The stale report over the two archives was still 584; over all three
(`captures-linux-arm64` is on this box) it is **109**, `difftest/stale-three-platforms-
2026-09-05.txt`: 72 of them in `stepping` are `(path gone)` because frame keys gained the
`Module.dll!` prefix since they were recorded. **Not pruned**; read that file, then
`cd difftest && python -m difftest.stale captures-win captures-osx-arm64 captures-linux-arm64 --prune`.
Both reports are committed as plain text so the Windows session can triage from them
without the archives; `captures-osx-arm64.zip` (Sep 5) still has to be carried by hand.

**Done 2026-09-04 (Windows, office, latest): the stale-entry report.** The adjudication
store remembers what it was asked (`seen`, `matched_entries`, `matched_rules`) and
answers `stale()`: entries and rules nothing matched under a pairing that was compared,
`flaky` listed apart and never counted, an uncompared pairing reported as unjudged rather
than stale. `run.py --stale` prints it after triage, one line per class as triage recorded
them, marking `(path gone)` where no capture in the run has the entry's location at all.
`python -m difftest.stale DUMP [DUMP...] [--prune]` is the offline form over any number of
capture archives, because one platform's run is not enough to prune from: the first
report on `captures-win` alone listed 648, and most carry a `PLATFORM linux-arm64` note or
were recorded on the Mac, current there and stale here. Pruned today, from the Windows
archive alone and only where the cause was the scenario's own shape: nine entries in
`nc-funcbreak`, `nc-breakpointwithoutstop`, `nc-attach`, left by the day's re-ports; a live
four-arm run of the three was green with nothing stale. README "Stale adjudications".
Seven new controls. **The full prune waits for both zips on one box:** `python -m
difftest.stale captures-win captures-osx-arm64 --prune`, after reading its report.

**Done 2026-09-04 (Windows, office, late): attach.** `"attach": true` on a scenario: the
harness starts the built program with `dotnet`, sends `attach` with its pid where the
launch would go, records the answer, and kills the process at the end if the adapter left
it; three controls; the porter sets the knob for `AttachRequest`; `nc-attach` re-ported.
hexdbg: `launch::attach` (the spike's path: `wait_for_coreclr`, version string, ICorDebug
for that runtime, `DebugActiveProcess`), `session::attach` building the same `Process` as
a launch with `by_pid` set (no main-thread guess, no early symbol answers), and a
`disconnect` without `terminateDebuggee` detaching (Stop, deactivate our breakpoints,
`Detach`); the DAP default for that flag follows how the session began. All four arms
stop once at `bp`; one `expected` class (pending wording). Two hexdbg bugs found by the
first live re-run missing the stop and a timed attach probe (`scratchpad`, re-derive
from README "Attach"): the day's just-my-code skip read the runtime's per-function
status, false for an already-running `Main` once in three on attach (now metadata), and,
the real one, a `setBreakpoints` arriving during the attach handshake made
`synchronised` Stop/Continue a mid-attach process, after which bound breakpoints never
fired (now: nothing loaded, nothing to stop for). 15 of 15 across three attach delays
afterwards. The attach ICorDebug is asked for as version 4.0 now, as the oracles do.
README "Attach". **Every surface the `--all` ports are about is now captured and implemented.**
`cargo test` 27; controls 140; 33 scenarios, all four arms, all green.

**Done 2026-09-04 (Windows, office, night): breakpoints set into the running process.**
`while_running` on the scenario (after the launch, wait `after_ms`, send the document's
set and the function set with nothing stopped, record both); the porter reads the
`Thread.Sleep` tell in `VSCodeTestBreakpointWithoutStop` and keeps those sends out of the
stopped scripts, so `nc-breakpointwithoutstop` now has no initial set and both breakpoints
go in while the debuggee sleeps. hexdbg: `synchronised` in `session.rs` stops the process
around a bind while `Running` and continues it, counted stops keeping a queued callback's
own stop intact. All four arms stop twice. Also: a `breakpoint` event that only repeats a
message the adapter's own set answer already gave is not recorded (sharpdbg re-announces
every pending breakpoint that way), which is what kept `breakpoint_messages` from
touching every scenario. README "Breakpoints set into the running process".

**Done 2026-09-04 (Windows, office, evening): conditional line breakpoints and the
`setBreakpoints` script are captured, and hexdbg skips breakpoints by netcoredbg's
just-my-code rule.** A breakpoint entry may carry `condition`; a scenario may carry
`breakpoint_changes`, each the document's whole set re-sent at a marker's n-th stop and
recorded as `breakpoints_set`; a `breakpoint` event with a message is recorded at the
next stop as `breakpoint_messages`. Four controls (130 total). The porter harvests the
line-breakpoint script through the shared anchoring, and a breakpoint-only chain that
changes its set, conditions one, or asserts more than one hit is a run to exit: that
flipped `nc-breakpoint` (six stops, was one) and `nc-nojmcbreakpoint` (four, was one);
every other port byte-identical. hexdbg: line conditions through `condition.rs`,
`supportsConditionalBreakpoints` true, `skipped_by_jmc` at bind (JMC status false, or
`[DebuggerHidden]` with the setting off) answered `verified: false` with the reason; its
chain is netcoredbg's on both. Findings: **sharpdbg passes a breakpoint silently when its
condition cannot be evaluated** (two of the three), and stops inside every attributed
method; **netcoredbg's message for a JMC-skipped breakpoint blames missing symbols**.
Write-up: README "Conditional line breakpoints, and the breakpoint script". A second
sharpdbg report is drafted (scratch, with the thread-list one), neither filed.

**Done 2026-09-04 (Windows, office, later): the thread list is a captured surface, and
hexdbg names threads as netcoredbg does.** `"threads": true` records at every stop the
count, the sorted names (netcoredbg's order is OS-thread-id order, random per run) and the
stopping thread's name; four controls; the porter sets it for `nc-threads`; a hand-written
`corpus/Threads` + `scenarios/threads.json` (a named worker, an unnamed one, both parked
then joined) gives the surface something to say, the upstream debuggee being one line.
hexdbg: `Thread._name`, else "Main Thread" for the first thread, else "<No name>"; its
list is netcoredbg's at every stop; the integration test asserts the stopping thread's
name. Two sharpdbg findings, both `gap`: it names the thread running `Main` "<No Name>"
and a frameless runtime thread "Main Thread" (managed id 1 is not the main thread on .NET
Core), and it lists that frameless thread at all. **The upstream report is drafted, not
filed** (scratch; re-derive from the README section and the raw probe if lost). Write-up:
`difftest/README.md` "The thread list". All 33 scenarios (a new hand-written one) run four
arms; `captures-win` refreshed for `threads` and `nc-threads`. **All three surfaces of
item 1 are done; what is left of the `--all` ports is in the new item 1 bullets.**

**Done 2026-09-04 (Windows, office): function breakpoints are a captured surface, both
upstream tests that use them are real diffs, and hexdbg implements the request with
conditions; its chain is both oracles' on the first run.** The harness knob:
`function_breakpoints`, the whole script of `setFunctionBreakpoints` sends in order, each
without `at` sent before `configurationDone` and each with `at`/`hit` sent at that
marker's n-th breakpoint stop, before the resume; the anchor is a marker rather than a
declared breakpoint because a function breakpoint's stop is on a line the scenario set
nothing on, and the hit count now covers every breakpoint stop. Each send records the
request and the answer (`verified`, `line`, `message`). Seven controls. The porter
harvests the `Context`'s list (`Add`/`Remove`/`SetFuncBreakpoints`) and anchors sends
through the same `_anchor_sets` the exception harvest now uses (both exception ports
byte-identical after the refactor). `nc-funcbreak` is six names over three sets and five
function-breakpoint stops, no line breakpoints; `nc-breakpointwithoutstop` gained its
`testfunc` set (upstream sets it into the *running* process, which stays uncaptured and
is said so). hexdbg (`breakpoints.rs`, new `condition.rs`): netcoredbg's name grammar
(trailing segments of `Ns.Type.Method`, parameters against the signature's C# spelling),
bound per module with symbols as it loads on the first visible sequence point, ids and
bindings kept across a re-set, and a condition grammar (comparisons, `!`, `&&`, `||`,
parentheses over literals and the Phase 1 evaluator, compared by value) evaluated in the
callback; a condition that cannot be evaluated stops and says so on the breakpoint. Five
stops on `nc-funcbreak` and two on `nc-breakpointwithoutstop`, landing for landing with
netcoredbg and sharpdbg. 60 divergences in four classes, one new: **netcoredbg answers
`line: 0` on every function breakpoint**, a placeholder recorded as `gap`. Write-up:
`difftest/README.md` "Function breakpoints". `cargo test` is 27. `captures-win` refreshed
for the two scenarios plus `nc-exceptionbreakpoint` and `basics` as the regression check.
Conditions are on function breakpoints only; `supportsConditionalBreakpoints` stays
false until a scenario sends a `condition` on a line breakpoint.

**Done 2026-09-03 (Windows, office, later): exception breakpoint filters are a captured
surface, both upstream exception tests are real diffs, and hexdbg implements the
filters; its chain is netcoredbg's at every stop.** The harness knob: `stops:
"until_exit"` (capture every stop until the program ends), a scenario-wide
`exception_breakpoints` sent before `configurationDone`, and per-breakpoint changes
applied at the n-th hit; every `exception` stop records `text` and `exceptionInfo`; a stop
on an unnamed line carries `line N` as its identity so the differ can align stops. Twelve
new controls. The porter harvests the filter changes from the checkpoint chain and anchors
each to a breakpoint hit (changes issued at an exception stop go to the next breakpoint
hit -- checked by hand to be equivalent for these two tests, see the README). `nc-
exceptionbreakpoint` is 63 stops and `nc-nojmcexceptionbreakpoint` 53, on netcoredbg and
hexdbg alike; sharpdbg has 54 on the first. hexdbg: `all` / `user-unhandled` with
netcoredbg's condition grammar (unit-tested), user code by the runtime's JMC status,
`exceptionInfo` from `_message` and `_innerException` without a func-eval, the v1
`Exception` callback no longer stops. 1,417 divergences judged in eighteen classes; the
findings (sharpdbg never stops for user-unhandled here, reports no inner exceptions, sends
no stop text; netcoredbg's "innermost" is the direct inner, and it lists an unwound frame
again) are in `difftest/README.md` "Exception breakpoint filters". Full suite re-run live
afterwards: 32 of 32 green, `captures-win` re-dumped and re-packed (0.3 MB). **Both sharpdbg
findings are filed upstream** (2026-09-03): user-unhandled never firing when the handler
is in `[DebuggerNonUserCode]` code is
[sharpdbg#49](https://github.com/MattParkerDev/sharpdbg/issues/49), no inner exceptions is
[sharpdbg#50](https://github.com/MattParkerDev/sharpdbg/issues/50), each with a reduced
repro measured against both oracles. When either is fixed, bump `refs/sharpdbg-version.txt`
and re-triage `nc-exceptionbreakpoint` / `nc-nojmcexceptionbreakpoint`.

**Done 2026-09-03 (Windows, office): all 32 scenarios run the hexdbg arm, and
`captures-win` is a complete four-arm archive.** The Mac's engine changes built and
tested green here first (`cargo test` 19). The full suite was re-dumped to
`captures-win` (32 of 32, about 32 minutes with four arms; every previously armed scenario
green on win-x64 with the Mac's `dap.rs` and `values.rs` changes), and the last eight
`--all` ports (`nc-nojmcbreakpoint`, `nc-threads`, `nc-funcbreak`, `nc-break`,
`nc-unhandledexception`, `nc-exceptionbreakpoint`, `nc-nojmcexceptionbreakpoint`,
`nc-attach`) were armed in the same run, triaged per class from the dump and confirmed
green live. No engine change: 50 entries and 8 rules in four classes, three of them the
usual (pending-breakpoint answer, frame naming, pool-thread bottom frames) and one new
policy recorded as `expected`: hexdbg, like sharpdbg, stops again on a `Debugger.Break()`
that sits on the line it just broke at, where netcoredbg suppresses it; `nc-break`'s chain
is landing-for-landing sharpdbg's. Write-up: `difftest/README.md` "The last eight ported
scenarios as hexdbg arms". **`difftest/captures-win.zip` (0.2 MB, gitignored) is packed
on the office box for the crossdiff** — carry it to the Mac, or the Mac's zip here.
`nc-nojmcbreakpoint` answered the open question in item 0: a user breakpoint in
`[DebuggerStepThrough]` code is honoured with `justMyCode: false`.

**Done 2026-09-03 (Mac): six more ported scenarios carry the hexdbg arm, and the
linux-arm64 "program is running" failure is explained and fixed on both sides.**
`nc-enum`, `nc-env`, `nc-evalnotenglish`, `nc-breakpoint`, `nc-breakpointwithoutstop`,
`nc-disconnect` are hexdbg arms, green here; 24 of 32 scenarios now run all four arms.
One hexdbg bug from it: a `[Flags]` value was composed in declaration order, now
`Enum.ToString`'s order (`flags_text`, unit-tested). One judgement: hexdbg presents an
enum as a leaf where both oracles expand it to `value__`; `expected`, 84 fingerprinted
entries. **The container flake was the harness, not the engine's stop reporting**: under
load hexdbg wrote a step's `stopped` before the `next` response, and `dapclient.wait_event`
handed that one event out twice (seen-list and queue both held it), so `stackTrace` was
asked of a running program and every later stop was one behind — four scenarios in the
logged full-suite container run, the same shape as the `nc-variables` observation.
Fixed in the client (exactly-once, with a control the old code fails) and in hexdbg
(response before the resume's events, as DAP specifies; seqs taken under the wire lock).
Write-up: `difftest/README.md` "Six more ported scenarios as hexdbg arms, and a stopped
event delivered twice". Confirmed: the full suite in the linux-arm64 container from the fixed commit, with the host suite running alongside for load, was 31 of 32 green with zero "program is running" answers and every hexdbg session's stop count equal to its resume count; the one red is the known `stepping` race (the stack below an async continuation, which landed on the other branch this run on all three pairings, `stepping.json`'s flaky rules describe it). The host suite run alongside it, the post-fix regression check on osx-arm64, was 32 of 32 green.

**Done 2026-09-02, night (Mac): hexdbg built, tested and green on macOS/arm64 — all 32
scenarios with the hexdbg arm, `cargo test` 18, the suite dumped to
`difftest/captures-osx-arm64` and packed to `captures-osx-arm64.zip` (gitignored) for the
crossdiff trip.** Three fixes, one platform-sized: a libc `pipe` name collision that had
never compiled (Windows skips the module); **every stop after an `await` hung**, because
the runtime's `NameChange` for a pool thread arrives with a null app domain on macOS, the
callback thunk emitted it without a controller, and nothing called `Continue` — the
session now falls back to the process as controller for any callback that has none
(`sample` on the wedged debuggee was the evidence; `HEXDBG_TRACE` logs every event and
`Continue` now); and an unloaded type's static answers `E_FAIL` here where Windows answers
`CORDBG_E_CLASS_NOT_LOADED`, mapped to the same refusal. Two platform findings on the
oracles, both recorded per platform as value-keyed entries under the existing notes:
sharpdbg's line numbers for runtime frames come from decompiling CoreLib, whose IL is
platform-specific (39 entries re-opened in `nc-nojmcasyncstepping`); and netcoredbg lists
one frame fewer in a pool thread's stack on macOS (`Task.ExecuteWithThreadLocal`, steps
34-35 of `nc-asyncstepping`) where hexdbg and sharpdbg list it on both machines. The
`stepping` race hit one run in three under Docker load and was green otherwise: the rule's
own description. Write-up: `difftest/README.md` "hexdbg on macOS/arm64: the first run".
**The `linux-arm64` row ran too**, from a clean clone in a container, all three arms
(the image now carries Rust and dbgshim): 32 of 32 captured to `captures-linux-arm64`,
every divergence judged per class. Its findings: netcoredbg omits
`ThreadPoolWorkQueue.Dispatch()` from a pool thread's stack there (its frame count now
differs on all three platforms; hexdbg's and sharpdbg's do not); sharpdbg emits 92
stack-less `stopped` events across `nc-stepping` on Linux and desynchronises its chain
(one `gap` class, worth reporting upstream with a container DAP log); and one
unexplained hexdbg failure seen once under full-suite load, `stackTrace` answering "the
program is running" at two stops of `nc-variables`, not reproduced in three logged
re-runs — an open item below, not a judgement.

**Done 2026-09-02 (Windows, office): `nc-evaluate` is green with hexdbg as the fourth
arm** (471 expressions, 14 stops; 1,399 divergences in fifteen classes, all adjudicated).
Five engine fixes fell out first, none of them triage: namespace-qualified and nested
type names in the evaluator (and a type by simple name from inside a nested class, whose
namespace was read off the wrong end of `Outer.Inner`), a base's static through the
derived type name, a lambda's captured locals lifted out of the `CS$<>8__locals0` /
`<>c__DisplayClass` environment under their own names (in the declaring method and in
the lambda body), no `namedVariables: 0` on a memberless object, and "property, Phase 3"
instead of "does not exist" for a static property. `ComError` now names its HRESULT.
**The finding worth carrying into Phase 3**: both oracles force a type's initializer with
a func-eval before reading a static (allocate-without-constructor, then
`GC.SuppressFinalize`), so they answer `5` where memory holds `0`; recorded as `gap` on
hexdbg with the side effect spelled out, and the policy left to the Phase 3 design.
Write-up in `difftest/README.md` "hexdbg as an arm: nc-evaluate". The harness got
`--from-dump DIR` (re-diff a run's own dump, one `--accept` per class, no relaunch), which
is how fifteen classes were recorded in a minute. All nine earlier hexdbg scenarios
re-run green; three `nc-variables` entries re-opened on the new property wording and were
re-recorded under their note, the stale three pruned by hand.

**Same day, later: `nc-evalarraysindexers`, `nc-asynclambdaevaluate`, `nc-sizeof` and
`nc-extensionmethods` are green with hexdbg too** (978 + 107 + 105 + 70, all adjudicated;
thirteen scenarios carry the arm, 4,023 divergences judged against it). Two more engine
fixes: indexing a type with an indexer, or a string, is refused as "indexer, a property,
Phase 3" rather than "not an array"; and a captured *parameter* was listed twice by the
morning's closure lifting (Roslyn keeps the slot and copies it into the environment), so a
lifted field now replaces a same-named entry in place. Findings, in `difftest/README.md`
under the same heading: netcoredbg calls `Item` (an indexer) as a property when expanding
and shows the `TargetParameterCountException` it gets; exceptions-as-success measured
against the engine (24); the pool thread's bottom frames are two arms against one now.
All thirteen re-run green at the end; two `collections` entries re-opened on the new
indexer wording and were re-recorded, the stale two pruned.

**Same day, evening: the two non-async ported stepping tests are green with hexdbg, and
the stepper is a different thing from the morning's.** `nc-stepping` (131 steps) and
`nc-nojmcnofilterstepping` (152) land on netcoredbg's marker at every step; the first
run had matched 20. Six stepper defects fixed, all in `difftest/README.md` "The ported
stepping tests, with hexdbg": coincident breakpoint+step callbacks merged into one stop
(`HasQueuedCallbacks`); just-my-code from the three debugger attributes per type and
method, and `Hidden`/`StepThrough` still honoured with it off; a follow-up state machine
that re-issues a step from compiler-generated code, a callee without sequence points, a
call's prologue, a symbol-less module, and the return from any of those; step starts
compared as source spans; `enableStepFiltering` implemented (default on, vsdbg's and
netcoredbg's name and default), as harness knob `enable_step_filtering`; and an IP in
hidden code attributed to the visible statement before it. **A recorded finding is
corrected**: netcoredbg's stepping over property getters is that option, not an
unconditional quirk; `stepping.json` now sets it off and netcoredbg enters the getter
like the other arms (15 stale entries pruned, the README paragraph carries the
correction). All sixteen hexdbg scenarios green live at the end. `--accept-pair` added
to the runner after a note landed on the wrong pairing. `tools/pdbdump` added.

**Same day, night: async-aware stepping, and the two async chains are green with
hexdbg.** `nc-asyncstepping` (45 steps) and `nc-nojmcasyncstepping` (14) land on
netcoredbg's marker with netcoredbg's reason at every step, step-outs of async methods
included; the only judgements are the three classes already recorded for every other
continuation-bearing scenario (frame naming, the pool thread's bottom frames, breakpoints
verified before launch). No func-eval anywhere: `ppdb` reads the async-method stepping
blob (yield/resume offset per await); a step over or into plants a breakpoint at the next
yield, then at its resume, filtered on a strong handle to the state-machine object; a
step out (and a step over/into at the method's last line, netcoredbg's rule) plants one
at the method's completion trailer and catch handler and, from there, steps out to a
caller waiting below or just-my-code-steps *in* through `SetResult` to the caller's
inline continuation, where the prologue follow-up reaches the resume label. Two stepper
corrections came out of the NoJMC chain, both netcoredbg's mechanism adopted: a step's
range ends at the next *visible* sequence point, and the runtime's stepper is always a
just-my-code stepper with every symbol-bearing module marked (attributes only with the
setting on), so symbol-less callees are stepped *through* rather than out of. Write-up:
`difftest/README.md` "Async-aware stepping". `HEXDBG_TRACE=<file>` traces every
`StepComplete` decision. All eighteen hexdbg scenarios re-run green; `cargo test` is 18.
**Next engine item: the fourteen `--all` ports as arms**, see item 0 below.

## The answer to "what's next"

**Spike S0 is finished and the language decision is recorded: Rust** (`WHY-RUST.md`).
Every validity condition in ROADMAP §10.6 is met, including the Linux smoke test.

**Phase 1 has started; milestones 1, 2 and 3 are delivered (2026-09-01, Windows, one
long session).** `hexdbg/` is a Rust workspace — `icordebug` (generated bindings, dbgshim,
the callback object), `ppdb` (portable PDB reader), `engine`, and the `hexdbg` DAP binary
— and **hexdbg is the third arm in difftest: all seven hand-written scenarios and the two
set-heavy ported ones (`nc-generic`, `nc-variables`) run it next to both oracles and are
green.** 1,364 divergences against netcoredbg, all adjudicated, one cause per note: most
`gap` on hexdbg, honestly (properties, indexers, method calls, user-defined implicit
operators and string assignment all need func-eval, Phase 3; generic type names in the
evaluator too; collection views and `$exception` are Phase 2), and **on netcoredbg where
the third arm is right**: array `.Length`, `Nullable<T>.HasValue`, `stepIn` entering a
property getter, unwound frames reported live, `error: 0xADDR` and empty refusal messages
(280 of them), float rendering, the stale tree after a struct-field set, the set response
that lags the assignment, and a legal `long`-constant-to-`ulong`. Tuple element names are
a gap on *both*. The design is `hexdbg/DESIGN.md`; the engine's own golden-value test
(`hexdbg/crates/engine/tests/basics.rs`) launches `corpus/Basics` and asserts what the
source says.

What the engine does now: launch through dbgshim's startup callback, `stopAtEntry`,
breakpoints bound from the PDB before the module loads (a line inside a multi-line
statement binds to the statement), one controller thread as the sole caller of
`Continue`, a `Stopped` state that owns every stop-scoped handle and drops it on resume,
stepping, async-frame locals from the state machine's hoisted fields, generic frames
named by their instantiation, a `Static members` node, a Phase 1 evaluator (identifiers;
`this` members; statics through an instance, the declaring class or a non-generic type
name; fields; auto-properties through their backing field; `Nullable` HasValue/Value;
array `Length` and integer indexing), and **`set`**: `setVariable`/`setExpression` for
primitives, enums, `decimal`, `Nullable<T>`, `null`, and another variable or expression
as the value, under C#'s implicit-conversion rules (10.2.3 for variables, 10.2.11 for
constants; a suffixed literal has its own type; `double d = 310.1f` holds the float's
value). **Every node remembers its path and re-fetches on each read**, which is what
makes the read-back after a set fresh — difftest's self-check caught the stale-snapshot
version of this on the first ported run, and it is the same bug netcoredbg still has.

```
cd hexdbg && cargo build --release && cargo test        # 18 tests; needs dotnet + dbgshim
cd ../difftest && python -m difftest.run scenarios/*.json scenarios/ported/nc-generic.json scenarios/ported/nc-variables.json
```

**Phase 0: §6.1, §6.2, §6.3, §6.4 and §6.5 are done.** `difftest/` drives **two** debuggers
over DAP, netcoredbg 3.2.0-1092 and sharpdbg `c182eb2`, captures
stack/scopes/variables/evaluate, **stepping** and **setVariable/setExpression**,
normalises, diffs and routes every divergence to triage. **32 scenarios** — 7
hand-written, 25 ported (of netcoredbg's 28 DAP tests) — three arms (netcoredbg/net10,
netcoredbg/net9, sharpdbg/net10). **3,437 divergences, every one adjudicated, all 32
green**, last full run 2026-09-01 on Windows.

```
cd difftest
python -m difftest.run scenarios/*.json scenarios/ported/*.json   # the whole suite
python tests/test_diffing.py                                      # 99 negative controls
```

`python tools/get_sharpdbg.py` (repo root) clones and builds the second oracle and pins
its commit in `refs/sharpdbg-version.txt`. `refs/` is fetched, not committed, so on a
fresh checkout that has to run before the suite will.

**§6.3 is ported and triaged.** `difftest/tools/port_netcoredbg.py` generates corpus
programs and scenarios from netcoredbg's own DAP tests (MIT, Samsung; attribution in
`difftest/corpus/ported/NOTICE.md`). Six ported, ~980 expressions against the 66 the
hand-written corpus asks. All six are green on all three arms: **1,502 divergences, every
one adjudicated — 1,353 `gap`, 149 `expected`**, in 1,082 fingerprinted entries and 20
rules. Findings are in `difftest/README.md`; do not re-derive them.

```
git clone --depth 1 https://github.com/Samsung/netcoredbg.git refs/netcoredbg
cd difftest
python tools/port_netcoredbg.py --list        # what is portable, and how big
python -m difftest.run scenarios/ported/*.json
```

**§6.3's premise was wrong** and ROADMAP §6.8 records the correction: 86 directories not 95,
and 30 of them are *already DAP*, so the MI→DAP translation it budgeted for was mostly done
upstream. Do not re-derive that.

**Stepping is captured** -- the first surface here that is not a value. A breakpoint may
carry a step script (`"steps": ["in", "over", "out"]`) and the capture records where each
step landed, named by the `// BREAK:` marker on that line. `scenarios/stepping.json` drives
it against `corpus/Stepping`; it is green, and it found on its first run that netcoredbg's
`stepIn` does not enter a property getter.

**Done since, 2026-08-31 (Mac session).** Items 1-4 below are all addressed; what is left
is triage, not mechanism.

1. **Stepping tests are ported.** `port_netcoredbg.py` harvests a step script out of the
   `Label.Checkpoint` chain -- each block asserts where the last step landed and issues the
   next, naming its successor, so following `from` -> `to` *is* the script. Four tests, 342
   steps: `VSCodeTestStepping` (131), `NoJMCNoFilterStepping` (152), `AsyncStepping` (45),
   `NoJMCAsyncStepping` (14). The chain must be *walked*, not read in file order, and an
   unreachable block is a hard error -- a partial port runs green for the wrong reason.
   Needed two capture knobs: `entry_steps` (these drive from the entry point and never
   return to a breakpoint) and `continue` in the step vocabulary.
2. **`setVariable` is still not captured.** Unchanged; still the next surface after
   stepping, 441 uses upstream.
3. **The remaining DAP tests (`--all`) are still unported.**
4. **§6.4's CI matrix exists** -- `.github/workflows/difftest.yml`, all four §0 target
   platforms x both runtimes, both oracles restored on each, plus a `crossplatform` job.

**Two findings from the stepping port, both new:**

* **netcoredbg is self-consistent across .NET 9 and .NET 10 over long step chains.**
  `nc-stepping` (131 steps) and `nc-nojmcnofilterstepping` (152 steps) produce **zero**
  divergences on the runtime axis. Async stepping is the exception and the reason is
  understood -- see below.
* **sharpdbg does not honour `stopAtEntry`**, so it never runs a ported step script at all.
  It runs on to the first breakpoint, or, where a test declares none, to program exit
  without ever stopping. **Confirmed in source rather than inferred**:
  `src/SharpDbg.Application/DebugAdapter.cs:359` parses it into `LaunchInfo.StopAtEntry`
  and nothing ever reads that property back. For our engine: `stopAtEntry` is not optional
  -- a client that asks to stop at entry and is carried into the program cannot set up
  before `main` runs, which is the §5 shape again.

**The async continuation stack differs systematically between .NET 9 and .NET 10** --
`Task.RunContinuations` / `AwaitTaskContinuation.RunOrScheduleAction` against
`PortableThreadPool.WorkerThread.WorkerThreadStart` / `TimerQueueTimer.Fire`. 472
divergences in `nc-asyncstepping`, and **three runs produced exactly 472 every time**, so
this is a real runtime difference and *not* the load-sensitive race quarantined as `flaky`
in the hand-written `stepping` scenario. Same region of the stack, different character; the
stable one is adjudicated as entries, the racy one as a rule.

**The platform axis is now a real axis** -- `python -m difftest.crossdiff A B` compares each
arm against *itself* across platforms, offline, from two `--dump` archives. Running the
suite on four platforms proves each arm agrees with the other arm *there*; it cannot see
one debugger answering differently on macOS than on Linux, because both arms move together
and stay green. Judgements live in `scenarios/adjudications/platform/`.

**The stepping port is fully triaged and green.** 657 divergences across the four
scenarios, all adjudicated: the async runtime difference as `expected`, sharpdbg's
`stopAtEntry` gap as `gap`, both as value-keyed entries so they self-invalidate if either
changes, plus the pending-message wording as a rule.

**Done 2026-09-01 (Windows, office).** The Mac's work reproduced here first: full suite,
all 17 green, dumped to `difftest/captures-win/` (gitignored; the Mac side of the
cross-platform pair is still to be taken). Then:

0. **`setVariable` and `setExpression` are captured** (a `set` script on a breakpoint,
   see `difftest/README.md` "Setting a value"), `VSCodeTestVariables` is ported as
   `nc-variables` (437 sets, 62 expressions), `nc-generic` got its 32 sets back, `basics`
   has a hand-written script. **18 scenarios at that point, 32 by the end of the day.** Findings, all from one arm's capture read
   by hand because the runtime axis had zero divergences on 479 sets: sharpdbg **exits**
   on the request ([sharpdbg#48](https://github.com/MattParkerDev/sharpdbg/issues/48)); netcoredbg's response to a property set carries
   the value from *before* the assignment while the read-back is right; 280 of its 286
   refusals have an empty message; the variables tree is stale after a struct-field set.
   Two porter corrections fell out (helper signatures differ per test; a continue-only
   chain is not a step script) and `nc-evaluate` was re-ported, still green.
   **A self-consistency pass** (`diffing.self_check`, response against read-back per
   arm, judged under a `<arm> (self)` pair) now catches the lag automatically: 22
   entries, all `gap`, all netcoredbg's own word against itself.
   **The remaining DAP tests are ported** (`--all`): fourteen more scenarios, one stop
   each, all green, runtime axis silent on every one. **32 scenarios.** Found: sharpdbg
   returns no scopes for a frame with no locals; a breakpoint-driven port must carry
   `justMyCode` (it does now); both arms report `Debugger.Break()` as `pause`.
   `VSCodeTestSrcBreakpointResolve` is refused (a second source file). Write-up in
   `difftest/README.md` "The rest of the DAP suite".

1. **The never-stops fast path is in.** Every wait for a `stopped` also listens for
   `terminated`/`exited`; a program that ends while the capture is still owed a stop
   records `exited_before_stop: true` and moves on, and a step that runs the program out
   lands on `<exited>` (distinct from `<no stop>`, now reserved for silence).
   `nc-nojmcnofilterstepping` went from a 60s timeout to under 10s for all three arms;
   `run.py` labels such an arm `exited` rather than `PROBLEM`. Seven new controls. The
   sharpdbg arm's `.errors` divergence went away with the timeout, and the new
   `.exited_before_stop` one is adjudicated `gap` under the same `stopAtEntry` finding.
2. **441 vs 437 is answered: 437 on both platforms.** `gap` is 197 on both; the four that
   went were `expected` instances. Recorded in `difftest/README.md`. Also recorded there:
   `nc-asyncstepping`'s runtime axis gave 466 here against the Mac's "exactly 472" — all
   judged, so the count is per machine, not a constant.
3. **sharpdbg's `stopAtEntry` bug is reported upstream:
   [MattParkerDev/sharpdbg#47](https://github.com/MattParkerDev/sharpdbg/issues/47)**, with measured evidence (a probe showed
   netcoredbg's `stopped reason=entry` at `Program.Main` against sharpdbg's `exited` 0.17s
   after `configurationDone`, no stop at all) and the three source references. **Do NOT
   patch our local copy** — an oracle we have fixed is no longer independent evidence.
   When upstream fixes it, bump `refs/sharpdbg-version.txt`; the value-keyed adjudications
   re-open by themselves.

## Do these next, in this order

Decided 2026-09-01 (Windows, evening), to be picked up by a fresh session on either
machine. The Windows box has everything fetched and built; a fresh clone needs "Resuming
on Windows". **The suite is the to-do list**: add `{"adapter": "hexdbg", "framework":
"net10.0"}` to a scenario's `arms`, run it, triage per class, fix what is ours, re-run.

0. **Phase 1, milestone 2 — the engine, scenario by scenario.** In this order, each one
   green before the next:
   * ~~Async-frame locals~~ **done 2026-09-01**: `ppdb` reads `StateMachineHoistedLocalScopes`,
     `frames::locals` presents `<name>5__N` fields as `name`, hoisted parameters by name,
     `<>4__this` as `this`. `stepping.json`'s locals match netcoredbg's exactly.
   * ~~Generic method frames by instantiation~~ **done**: `ICorDebugILFrame2::
     EnumerateTypeParameters`, class-then-method arguments.
   * ~~`generics.json`, `shapes.json`, `collections.json`, `graphs.json`, `asynciter.json`
     as arms~~ **done, all green.** What they cost on our side, fixed the same day: a
     breakpoint inside a multi-line statement bound to the *next* statement (`resolve_line`
     now prefers a covering sequence point), a jagged array rendered `{int[][2]}`, an
     empty array carried `indexedVariables: 0`, auto-property storage showed as
     `<Amount>k__BackingField` (now the property's name, and `member` reads an
     auto-property through its backing field), `grid[1, 2]` and `Nullable.HasValue/Value`
     refused. Still open from them, all recorded as `gap` on hexdbg: `$exception`
     (Phase 2), tuple element names (`TupleElementNames` custom debug info; netcoredbg
     fails them too), Span<T> indexing, and everything that needs func-eval.
   * ~~**`set`** (milestone 3)~~ **done**: see the summary above. Strings stay refused
     with the `NewString` reason; those entries re-open with func-eval.
   * **The rest of the ported suite as arms**, one scenario at a time: ~~`nc-evaluate`~~
     **done 2026-09-02** (the Phase 3 and `0xADDR` notes from `nc-generic` reused
     verbatim; the type-initializer finding is new, see the top of this file),
     ~~`nc-evalarraysindexers`, `nc-asynclambdaevaluate`, `nc-sizeof`,
     `nc-extensionmethods`~~ **done 2026-09-02** (dump once, triage with `--from-dump`,
     confirm live). ~~`nc-stepping`, `nc-nojmcnofilterstepping`~~ **done 2026-09-02,
     evening**, every step on netcoredbg's marker. ~~Async-aware stepping, then `nc-asyncstepping` (45) and
     `nc-nojmcasyncstepping` (14) as arms~~ **done 2026-09-02, night**, every step on
     netcoredbg's marker, no func-eval (the summary at the top of this file; the design
     in `difftest/README.md` "Async-aware stepping"). What was the "other half", step out
     via `SetNotificationForWaitCompletion`, turned out not to need the func-eval: a
     breakpoint on the method's completion trailer plus a just-my-code step in through
     `SetResult` reaches the caller's inline continuation. The one case that does not
     cover, a continuation the runtime schedules rather than inlines, is recorded there
     as a limitation for a scenario to catch. All four stepping tests (342 steps) now
     run the stepper. ~~**Next: the eight `--all` ports still without the arm**~~ — the six
     one-stop ones (~~`nc-enum`, `nc-env`, `nc-evalnotenglish`, `nc-breakpoint`,
     `nc-breakpointwithoutstop`, `nc-disconnect`~~ **done 2026-09-03, Mac**) cost an
     afternoon including the Flags bug; ~~the rest~~ (~~`nc-nojmcbreakpoint`, `nc-threads`,
     `nc-funcbreak`, `nc-break`, `nc-unhandledexception`, `nc-exceptionbreakpoint`,
     `nc-nojmcexceptionbreakpoint`, `nc-attach`~~ **done 2026-09-03, Windows**, no engine
     change, README "The last eight ported scenarios as hexdbg arms"). **All 32 scenarios
     now run all four arms.** What the eight are *about* upstream is still not captured —
     first-chance exception filters, function breakpoints, the thread list, attach — so
     the next engine surfaces come from item 1 (each knob makes one of these a real diff)
     and from attach below.
   * ~~**Attach**~~ **done 2026-09-04 (Windows)**: the `attach` knob, three controls,
     `nc-attach` re-ported, hexdbg attaching by pid and detaching on disconnect. README
     "Attach". Attach by process name is not built (no scenario asks).
   * ~~**Harness**: a report of adjudication entries that no longer match anything~~
     **done 2026-09-04**: `run.py --stale` for one run, `python -m difftest.stale` over
     every platform's archive, `--prune` there (README "Stale adjudications"). The full
     prune needs the Mac archive beside the Windows one; see item 3.
     `--accept-left` / `--accept-right` (value globs, matched against the runner's
     rendering of a value: a repr, so `''` is the empty string and `*0xADDR*` the bare
     HRESULT) exist now for one path shape carrying two causes.
   * **Measure on a clean machine** — `python tools/bench_ready.py` must print CLEAN
     before any number that decides anything.

1. **Capture the surfaces the `--all` ports are actually about**, each a scenario knob
   plus a record shape the way `set` was (`difftest/README.md` "Setting a value" is the
   template, `capture.py` `_run_sets` the code to mirror, `tests/test_diffing.py`'s fake
   client the place a control goes):
   * ~~**Exception breakpoint filters**~~ **done 2026-09-03 (Windows)**: the knob, the
     capture, twelve controls, the porter's harvest, both tests re-ported as run-to-exit
     chains (63 and 53 stops), hexdbg implementing the filters and `exceptionInfo`, all
     four arms green. README "Exception breakpoint filters". Left open there: a `hit` on
     an exception marker (so a change issued at an exception stop needs no hand check),
     and what each arm does after the unhandled stop.
   * ~~**Function breakpoints**~~ **done 2026-09-04 (Windows)**: the knob, the capture,
     seven controls, the porter's harvest sharing the exception anchoring, both tests
     re-ported, hexdbg implementing names and conditions, all four arms green. README
     "Function breakpoints". Left open there: a `condition` on a *line* breakpoint (the
     gate exists; no scenario sends one), and setting a breakpoint into a running process.
   * ~~**`threads`**~~ **done 2026-09-04 (Windows)**: knob, capture, four controls, port,
     a hand-written `threads` scenario, hexdbg naming threads as netcoredbg does, all four
     arms green. README "The thread list". Two sharpdbg findings drafted for upstream.
   * ~~**A `condition` on a line breakpoint**~~ **done 2026-09-04 (Windows)**, with the
     whole `setBreakpoints` script (`breakpoint_changes`) and `breakpoint_messages`;
     `nc-breakpoint` and `nc-nojmcbreakpoint` re-ported whole; hexdbg conditions and the
     just-my-code skip; all four arms green. README "Conditional line breakpoints".
   * ~~**A breakpoint set into a running process**~~ **done 2026-09-04 (Windows)**: the
     `while_running` knob (send after N ms with nothing stopped), two controls, the porter
     reading the `Thread.Sleep` tell, `nc-breakpointwithoutstop` re-ported with no initial
     set, and hexdbg's `synchronised` (Stop, bind, Continue on the controller thread). All
     four arms stop twice. README "Breakpoints set into the running process". **Every
     surface the `--all` ports are about is captured now except attach.**
   Each one: knob → capture → control → port (`--force` on the affected tests, check the
   scenario diff is additive) → run → triage per class → README section → commit.

2. **Phase 1: the engine — STARTED; milestone 1 done, see item 0.** The design pass
   below was written (`hexdbg/DESIGN.md`) and built to; what follows is kept as the brief
   it was. ROADMAP §7: launch / attach, breakpoints, stepping, stacks,
   scopes, as a DAP adapter that becomes **the third arm in difftest** (§6.1 always
   wanted three). **Start with a design pass, written down before code**, because these
   are decisions and the spike answered only some of them:
   * **Crate layout.** What in `spike-s0/src/harness-rust/` is the engine's ICorDebug
     layer (the hand-built vtables and thunks, the four managed-callback vtables, `proc.rs`
     `find_coreclr` per platform, the pump thread, the `ComPtr` rooting) and what was
     spike-only (the value walker, the checksum, the timing). Likely an `icordebug` crate
     (raw COM surface, generated from the IDL by `tools/idl_vtable.py`, never by hand),
     an `engine` crate (sessions, breakpoints, stepping, frames, values; no protocol
     types), and a `dap` binary (stdio transport, request dispatch, the DAP types). ROADMAP
     §5 says the agent surface lives in the engine, not the wrapper: keep the engine API
     rich enough that §4's surfaces do not need the protocol layer to compute anything.
   * **Threading.** Hard-won fact 1: never `Continue` from inside a managed callback.
     Callback thread queues events; a controller thread owns the ICorDebug process and
     issues Continue/Step; the DAP thread talks to the controller through a channel.
     Write this down as the invariant before the first line, and test it with the
     re-entrancy failure mode the spike hit (it looks exactly like an attach failure).
   * **The first milestone, scored by difftest:** a `hexdbg` adapter entry in
     `difftest/difftest/adapters.py` (`argv`, `available`, `version`), launching
     `corpus/Basics`, honouring `setBreakpoints`, `configurationDone`, `stopAtEntry`
     (not optional; §5 and sharpdbg#47), then `stackTrace` / `scopes` / `variables`
     well enough that `basics.json` runs with **hexdbg as a third arm**. Every divergence
     between it and the oracles lands in the same triage flow; the 3,437 recorded
     judgements already say which oracle behaviour is a gap and which is the reference.
     After that the suite is the to-do list, in ROADMAP §7 order: stepping (`stepping.json`,
     then the four ported stepping tests), `evaluate` (Phase 3 is the real evaluator; a
     minimal one that resolves locals and members unblocks most scenarios), `set`.
   * **What not to do:** no expression evaluator beyond member access in Phase 1; no
     value presentation beyond type-in-braces (Phase 2 owns `DebuggerDisplay`); no agent
     surface (Phase 4). One feature at a time, each with a difftest scenario going green.
   * **Measure on a clean machine** — `python tools/bench_ready.py` must print CLEAN
     before any number that decides anything (NEXT "Before any deciding measurement").

3. ~~**Run `crossdiff` on the two real archives.**~~ **Ran 2026-09-05 on the Mac; the report and its class list are at the top of this file, triage is the open work.** The paragraph below is the original plan. The Mac half is
   `difftest/captures-osx-arm64.zip`, taken 2026-09-02 night with the hexdbg arm, all 32
   green. **The Windows half is `difftest/captures-win.zip` on the office box, packed
   2026-09-03** from a complete 32-of-32 four-arm dump (the eight scenarios armed that day
   have hexdbg captures only on this side; `crossdiff` compares an arm against itself, so
   they contribute their three oracle arms). Carry one zip to the other machine, unpack
   beside the other, and `python tools/ci_local.py --crossdiff captures-win
   captures-osx-arm64`. The platform axis has never been exercised on real captures from
   two machines; one difference it will find is already known (netcoredbg's pool-thread
   frame count, README "hexdbg on macOS/arm64"), which makes a good first control. Both
   zips are gitignored and `noted` carries text, not files, so the trip is a USB stick or
   a cloud folder.

4. ~~**Watch sharpdbg#47 (stopAtEntry) and #48 (setVariable exits the process).**~~
   **Both fixed upstream in 0.1.17; pin bumped to `293d77f` on 2026-09-02 and the whole
   suite re-triaged** (516 obsolete judgements pruned, nine scenarios re-noted, all 32
   green, every arm `ok`). Findings in `difftest/README.md` "sharpdbg 0.1.17". Two new
   sharpdbg defects worth reporting upstream, not yet filed: it honours none of the
   debugger attributes (`DebuggerStepThrough`/`NonUserCode`/`Hidden`) and has no step
   filtering, so a `stepIn` enters them; and its new display-class lifting lists a
   captured parameter twice. `tools/get_sharpdbg.py` now reads and prints as UTF-8 (the
   0.1.17 commit subject has an emoji).

## CI runs on our own machines now — read this before re-enabling Actions

**Changed 2026-09-01.** `.github/workflows/difftest.yml` is `workflow_dispatch` only, and
`tools/ci_local.py` is the matrix. Nothing runs on a hosted runner unless someone clicks it.

**Why, with the numbers, so this is not re-argued.** One matrix fire is **ten jobs** —
`controls` + `suite` ×4 + `crossplatform` + `spike` ×4 — of which two are macOS at a **10x**
minute multiplier and two Windows at **2x**. Measured: **~420 included minutes per push**
against a **2,000/month** allowance, so **five pushes exhaust the month**. On 2026-09-01
four commits did exactly that: 2,520/2,000 used, gross metered usage $15.12 in one day,
**and all five runs failed** — a month of allowance a day, returning no green. Nothing was
billed (no payment method on the account, so `Billed amount` was $0 and GitHub refuses to
create even a $0 budget without a card), but the allowance is real and the failure was
free only by accident.

**Coverage did not shrink.** ROADMAP §0 names four targets and two machines cover all four:

| Target | Machine | How |
|---|---|---|
| `win-x64` | office box | native |
| `linux-x64` | office box | container, `--docker` |
| `osx-arm64` | M4 | native |
| `linux-arm64` | M4 | container, **native** arm64 |

ROADMAP D3 already assumed this — "linux-arm64 is nearly free once osx-arm64 works and
covers … Docker-on-Apple-Silicon". `linux-arm64` belongs to the **Mac**, not the office
box: Docker here would need QEMU, and an emulated architecture under a timing-sensitive
debugger manufactures divergences rather than finding them.

```
python tools/ci_local.py --controls      # 99 negative controls, seconds, no SDK
python tools/ci_local.py --all           # controls, engine build+tests, full suite
python tools/ci_local.py --docker        # linux-x64 from a clean clone in a container
python tools/ci_local.py --pack captures-win-x64      # zip, to carry to the other machine
python tools/ci_local.py --crossdiff captures-win-x64 captures-osx-arm64
python tools/ci_local.py --install-hook  # pre-push runs --controls; --no-verify skips
```

`--suite` dumps to `captures-<host rid>` by default (`captures-win-x64`, `captures-osx-arm64`);
the older `captures-win/` on the Windows box predates that naming. `--pack` exists because
`difftest/.gitignore` ignores `captures-*/` — git is not the transport for these, and at
~0.2 MB zipped they travel fine by any other route.

**The one thing hosted CI gave us that a developer box cannot** is fresh-machine
verification: a runner starts from nothing, so it proves `get_netcoredbg.py` and
`get_sharpdbg.py` still work from a bare checkout, which a machine with everything cached
would never notice. That is what `--docker` replaces, and it is why the container **clones
the repo from a read-only mount** instead of bind-mounting it writable — a writable mount
would reuse the host's `refs/` and `tools/netcoredbg/` and prove nothing.

**Two things a hosted runner was never eligible for anyway.** ROADMAP §10.7: a shared
runner cannot produce a number worth quoting, and §8.3 requires `bench_ready.py` CLEAN for
anything measured. And `difftest.yml`'s own comment says flakes are handled by adjudication
rather than retry — a loaded shared runner produces *more* of the load-sensitive race
already quarantined at about one run in seven, and each one costs a human triage pass.

**If this repo goes public, the runners become free and `push` is worth restoring** — the
workflow is kept intact for exactly that. Two things block going public today and neither
is large: there is **no `LICENSE` and no root `NOTICE`** anywhere in the tree (the only
licensing artifact is `difftest/corpus/ported/NOTICE.md`), which ROADMAP §8 rule 5 requires
before shipping MIT-derived Samsung material. Until then, re-enabling automatic runs is a
decision to price first, not a default to drift back into.

## Resuming on the Mac

### Read this first, added 2026-09-22 on the Mac — the M5 job is done through the osx half

The M5 zip is unpacked and verified, `captures-osx-arm64` is re-dumped on the M5 engine and
triaged (commit `03e5441`), the win-vs-osx crossdiff is triaged (`211ae69`), and **the Linux
container run, the two `*-vs-linux` crossdiffs and the three-platform prune are the open steps**
— the 2026-09-22 block at the top of this file lists them in order and says what to expect.
`cargo test` needs `~/.dotnet` on PATH too, not only the difftest step. Everything below this
heading is history.

### Read this first, added 2026-09-18 on Windows after M4 — it changes two facts below

The job below still stands, but two of its facts have moved and one of them would waste a
morning:

- **The Windows `captures-win-x64` directory AND zip are both the item 11 generation**
  (2026-09-18, 10:29-11:49Z, all 37 on one date, 37 green), four milestones past the M3c
  archive that job was written around. **The zip was re-packed in the fourth sitting**, so
  the warning that used to live here — a zip two generations behind its own directory — no
  longer applies, and a copy of it is the current archive. Take it as it is.
- **Item 8a is verified and committed** (`fa12d8b`), and **M4, item 10 and item 11 have all
  landed on top of it**: interface dispatch, the indexer expression, `int[,]::Get`,
  `is_assignable` from the interface table, a string's length read as UTF-16 code units, and
  the unrun-`.cctor` flag and refusal sentence. `cargo test` is **191**. So the M3c-era
  expectations below — five new classes, the `TestTimeOut()` note, the `constrained.` call —
  are out of date in one specific way: `TestTimeOut()`'s recorded cause was **wrong** and M4
  corrected it. Do not re-derive that; the account is at the top of this file.
- **One thing to expect when you re-dump on the Mac**: the 35 `str[...]` entries in
  `nc-evalarraysindexers` and one in `nc-evaluate` now carry a longer refusal that names the
  static and its declaring type. Those are triaged on Windows and travel in the store, so a
  Mac run should be green on them; if it is not, the arm ran an older binary.
- ~~The Mac's own archives are still M3a's.~~ **No longer true as of 2026-09-18: both were
  re-dumped on this engine and the prune is done.**

### The job, written 2026-09-15 on Windows (evening), after M3c — **DONE 2026-09-18 (Mac). Kept as history; the account of the run is at the top of this file.**

**Done in the order below, with two departures worth knowing.** Step 1's gate needed the two
environment fixes at the top of this file (an `SDKROOT` pin, **since fixed properly by the
2026-09-19 Xcode update and no longer wanted**, and `~/.dotnet` rather than the 8.0 install
on PATH, which still is) and a corpus rebuild before it read 191. Step 2 took the **item 11** zip,
not the M3c one this job was written around — four milestones newer, verified by content (37
scenarios, all `taken` 2026-09-18 10:29–11:49Z, runtime 10.0.1). Step 3 came back 36 of 37
with one new class, triaged as `gap` (the `dictis[...]` account above). Steps 4–6 ran clean:
container archive green, **1304 pruned**, 0 stale entries, 16 stale rules left for a person,
both zips re-packed.

The same job as last time, two engines later: the Mac never ran the M3b job (Windows went
straight on to M3c the same day), so the osx and linux archives are still M3a's and this
box's stale count cannot be read from one platform. **The Windows archive travels, and
which one you have matters**: the M3c re-dump on Windows was interrupted at 26 of 37 on the
evening of 2026-09-15, but **it was finished on 2026-09-17, so the zip on the Windows box is
now the whole-37 M3c one** (no `_meta.json` `taken` before 12:00Z on 2026-09-15). Tell it by
content, because a copy you carried earlier may still be the M3b zip packed 10:48 on
2026-09-15 (every `taken` that day before 06:00Z, runtime 10.0.1). With the M3c zip, unpack
it over the Mac's M3a `captures-win-x64` as usual. With an old M3b copy the job still works
— the prune rule keeps anything the Windows archive still matches — but M3c's five classes
will show on the Mac as rows the Windows archive does not yet cover; triage them by the
notes already in `nc-evaluate`/`views`/`generics` and do not prune against them. Expect the
new triage classes to be M3b's twenty (`tools/triage_classes_m3b.json`) plus M3c's five
(`Delegate.Method` into an allocation; `SortedSet.Min`/`Max` and `ValueRef` as a struct or
byref return no synthetic can spell; `Calc1(1.0M)` as `1.0`; `point.ToString()` at the
handler local; `TestTimeOut()` at the `constrained.` call), all recorded in
`nc-evaluate`/`views`/`generics` with a note each. Item 8a's fixes are Windows work, not
the Mac's; do not start them here. **The 2026-09-17 warning that they were unverified is
withdrawn: Windows verified them on 2026-09-18** — 37 of 37 green, ten new entries in three
classes. Build and run freely; there is nothing here to check out an older commit for.
**But the Windows archive was NOT re-dumped**: that run was interrupted 17 of 37 in, so
`captures-win-x64` on the Windows box is mixed and `captures-win-x64.zip` is still the
whole-37 M3c one. **Do not crossdiff against a Windows archive carried before Windows has
finished that re-dump** — half of it would be a different engine, and the platform axis
cannot tell that apart from a platform difference. **One thing to know before you triage the osx
axis**: `scenarios/basics.json` now asks four `Probes.*` expressions, so `basics` has four
more `evaluate` paths than any archive taken before 2026-09-18. Their hexdbg answers are
platform-independent (the interpreter reads metadata and debuggee memory, not the host), so a
*platform* divergence on one of them would be a real finding rather than noise — but an older
Mac archive simply will not have the paths, which reads as stale, not as a difference.

1. `git pull`. Everything under `hexdbg/` changed; `cd hexdbg && cargo build --release &&
   cargo test` must be **186** — 182 was M3c's count, and item 8a's four tests landed
   2026-09-17, verified against difftest on Windows 2026-09-18.
   `--release`, not plain.
2. Unpack the carried `captures-win-x64.zip` over `difftest/captures-win-x64`, and check by
   content: 37 directories, runtimes ending `10.0.1`, and every `_meta.json` `taken` either
   2026-09-15 **after 12:00Z** or 2026-09-17 — the 11 re-taken that day are the ones that
   made the archive one generation. An archive with any `taken` before 12:00Z on 2026-09-15
   is the old mixed one; get the current zip instead.
3. `export DOTNET_ROOT="$HOME/.dotnet"; export PATH="$HOME/.dotnet:$PATH"`, then
   `cd difftest && python3 -m difftest.run scenarios/*.json scenarios/ported/*.json --dump captures-osx-arm64`.
   Expect untriaged rows: the platform axis has never been triaged and M3b's new generic
   rows will show it in new places. **Triage per class**, one note each, as on Windows;
   `tools/triage_classes_m3b.json` is the Windows table and most of its classes will match
   by value on the Mac — read `tools/triage_coverage.py`'s report before accepting any.
4. `open -a Docker`, wait for `docker info`, `python3 tools/ci_local.py --docker` for the
   `linux-arm64` arm (~20 minutes, cached image). Verify by content as in step 2.
5. `python3 -m difftest.stale captures-win-x64 captures-osx-arm64 captures-linux-arm64`;
   the first line must say three platforms. Read the classes — expect M3b's own "generic
   calls need their type arguments" and "Phase 1 refuses a generic name" notes to be the
   bulk, all correctly stale — then `--prune`, then `python3 tests/test_diffing.py`.
6. Commit the pruned files and the osx/linux adjudications, push, check
   `git log origin/main..main` is empty. Re-pack both zips as last time.

### The job, written 2026-09-14 (Mac, night) — **DONE 2026-09-15 (Mac, morning)**

**Finished 2026-09-15 morning, in the order below.** Step 1 went red for a reason that
turned out to be the harness (the paragraph after the list), and once fixed came back
36 of 37 green with one row to judge. The three-archive stale report read **823**, one of
which was the 8-frame `asynciter` sibling of that row and was flipped to `flaky` rather
than pruned; **822 pruned, 0 stale entries left, the same 16 stale rules left for a
person**; `tests/test_diffing.py` green; every scenario re-diffed green from all three
archives afterwards (37, 37, 37); both zips re-packed (`captures-osx-arm64.zip`, asynciter
taken `2026-09-14T17:27:01Z`, runtimes ending 10.0.11; `captures-linux-arm64.zip`,
`2026-09-15T01:58:28Z`, 10.0.12). The list is kept as it was written:

1. `open -a Docker`, wait for `docker info` to answer, then
   `export DOTNET_ROOT="$HOME/.dotnet"; export PATH="$HOME/.dotnet:$PATH"` and
   `python3 tools/ci_local.py --docker`. The image is cached, so it is ~20 minutes, not an
   hour. It writes straight into `difftest/captures-linux-arm64` scenario by scenario —
   which is why tonight's interrupted run (12 of 37 re-taken) was **restored from
   `captures-linux-arm64.zip`, the 2026-09-13 run**, rather than left mixed. Verify the
   result by content before going on: 37 directories, every `_meta.json` `taken` on
   2026-09-15, runtimes ending `10.0.12`.
2. `cd difftest && python3 -m difftest.stale captures-win-x64 captures-osx-arm64 captures-linux-arm64`.
   The first line must say three platforms. **Expect more than 162.** A preview tonight
   with the *old* Linux archive said 162 (156 of them M2b's `$exception` refusal rows in
   `nc-exceptionbreakpoint` and `nc-nojmcexceptionbreakpoint` whose text M3a changed, plus
   1 in `nc-evalarraysindexers`); the old archive still matched M3a's own stale set, so the
   real number is that plus what only a fresh Linux archive releases. Read the classes.
   Then the same command with `--prune`, and `python3 tests/test_diffing.py`.
3. Commit the pruned files and push, then check `git log origin/main..main` is empty (the
   pre-push hook has blocked a push here before). Then re-pack the two archives the other
   boxes carry: `captures-osx-arm64.zip` and `captures-linux-arm64.zip` (`--pack` overwrites).

**Step 1 went red on 2026-09-15, and the cause was the harness, not the platform.** The
first pinned-looking container run came back with 280 untriaged rows in four scenarios,
every one on the netcoredbg-vs-sharpdbg pairing: sharpdbg's step chains in `nc-stepping`,
`nc-asyncstepping` and `nc-nojmcasyncstepping` leaving netcoredbg's markers partway through
and exiting early, and `generics` rendering a tuple as `(1, "one", (2,3))` where every other
archive, this row's own 2026-09-13 dump included, has `(1, one, (2,3))`. netcoredbg's chains
were identical to 2026-09-13 step for step. The recorded procedure for a red `--docker` run
is to re-run it with `DIFFTEST_DAP_LOG` on, and that was started — and then the log of the
run said what the log of the first had lost in its tail: `sharpdbg: 2ded2208 2026-09-15
better tuple variable display`. **`get_sharpdbg.py` cloned upstream HEAD at depth 1 and the
only pin was `refs/sharpdbg-version.txt`, gitignored and per machine.** The boxes kept the
checkout they made on 2026-09-02, so they stayed at `293d77f`; the container clones the
repo fresh and runs the script every time, so the linux row diffed against whatever upstream
HEAD was that day. Nothing landed upstream between 2026-09-02 and 2026-09-14, so every
earlier linux archive was at the pin by luck; on 2026-09-14 nine commits landed, "fix async
stepping" and "better tuple variable display" among them, and the next run was the first
to see them. Same gap `fetch_idl.py` closed the day before, same phrase in the record:
harmless by luck. **Fixed as the netcoredbg script already does it: a committed `PIN` in
`tools/get_sharpdbg.py`**, checked out by a shallow fetch by hash, a drifted checkout moved
back on a plain run, `--update` the one way forward and it says to bump `PIN`. The
fresh-clone, update and return-to-pin paths were run in a scratch copy before the commit.
The red archive was kept aside in the session scratchpad and not diffed against; nothing
was recorded from it, because a judgement against an oracle build no other archive has seen
is not attributable to anything.

**Done tonight, so it is not re-done.** `git pull` (already at `6470c5e`); both new fetch
steps — `fetch_idl.py` needed the `certifi` bundle on this box (`SSL_CERT_FILE=$(python3 -c
"import certifi;print(certifi.where())")`; python.org's 3.14 ships no system certs), and
the pin warned as designed, naming 10.0.11 once `dotnet` was on PATH (with it off PATH the
warning says "this box has no 10.x", which is the tool being literal, not a bug);
`runtime-v10.0.11` fetched beside the pin. sharpdbg rebuilt in place at `293d77f` without
`--update`. `cargo build --release` and `cargo test` **166**, the Windows number exactly.
`captures-win-x64.zip` verified by content (37 scenarios, `asynciter` taken
`2026-09-14T05:39:35Z`, runtimes ending `10.0.1`) and unpacked over `captures-win-x64`.
**The suite re-dumped to `captures-osx-arm64`: 37 of 37 green, zero untriaged, zero
re-openings**, all four arms in every scenario, `net9.0` present, taken
`2026-09-14T17:27Z`–`17:43Z`.

**Both second-platform checks pass, and they are the argument M2 and M2b wanted.** On
macOS/arm64 with CoreLib 10.0.11, `nc-evaluate`'s `static_i_p_parent` and
`static_i_p_child` agree with netcoredbg (`302`, `402`, through both spellings). And
`System.Exception`'s six interpreted rows agree with netcoredbg on **exactly the rows they
agree on under Windows 10.0.1**: `graphs` 12 of 12, `nc-exceptionbreakpoint` 215 of 228,
`nc-nojmcexceptionbreakpoint` 166 of 174, and the refusals fall at the same stops with the
same reasons on both boxes. A getter interpreted from a different patch's IL on a
different architecture gives the same answers.

**The patch explanation, checked — and it was wrong.** Resume item 6 flagged that this
file's reading of `nc-nojmcasyncstepping`'s sharpdbg line divergences ("CoreLib moved
between 10.0.11 and 10.0.12") did not survive a source diff. The recorded numbers are not
source lines at all: sharpdbg attributes a line and column in its *own decompilation* of
the CoreLib type to a framework frame (`PortablePdbWriter2`, one file per top-level type),
so the question is whether the decompiled type moves with the patch or with the platform.
Measured with `ilspycmd 11.0.0.9375` — the exact `ICSharpCode.Decompiler` version sharpdbg
pins — over five shipped CoreLibs (this box's osx-arm64 10.0.11, the container's
linux-arm64 10.0.12, and the linux-arm64 10.0.11, win-x64 10.0.1 and win-x64 10.0.11
runtime packs from NuGet), four types each:

| axis | `Thread` | `ThreadPoolWorkQueue` | `ExecutionContext` | `PortableThreadPool` |
|---|---|---|---|---|
| patch only, linux 10.0.11 → 10.0.12 | identical (stamp only); `StartCallback` 427 → 427 | identical | identical | identical |
| platform only, osx → linux, both 10.0.11 | 25 lines; `StartCallback` 442 → 427 | 27 lines, `DispatchItemWithAutoreleasePool` | identical | identical |
| patch only, win 10.0.1 → 10.0.11 | identical (stamp only) | **81 lines, before `Dispatch`** | identical | identical |
| win 10.0.1 vs osx 10.0.11 | 381 lines; `StartCallback` 730 vs 442 | 130 lines | identical | 301 lines |

Every differing line on the platform-only row is macOS-only CoreLib code: the
`FEATURE_OBJCMARSHAL` autorelease pool around the thread start and around `Dispatch`, and
the `TARGET_OSX` block that names the native thread (`Thread.cs` line 75 at v10.0.11). The
two methods it moves are the only two the osx-vs-linux class names, and the two types it
leaves identical are the two that class never mentions. **So it is the platform, and
aligning the three boxes' patches will not make those entries stale.** Windows is the same
finding with one honest exception: `ThreadPoolWorkQueue` did change between 10.0.1 and
10.0.11, before `Dispatch`, so the win-vs-osx `Dispatch` entries carry both axes. And
`ExecutionContext` decompiles identically everywhere yet the win-vs-osx class records a
different line *and column* in it, so that frame is stopped at a different statement of
the same method — the Windows thread pool dispatching the continuation differently — and
was not separated further. **Acted on as per-class triage, not a bulk change**: the two
notes (21 entries darwin-vs-linux, 39 win-vs-osx, all `expected`, verdicts untouched) now
say this, the README passage that said "the patch axis, most likely" is corrected, and the
sentence at "Line numbers are not" above this section is now wrong on its face and points
here. Verdicts stay `expected` because neither debugger is wrong about its own CoreLib.
Absolute line numbers differ from sharpdbg's (485 vs 442) because its file has a header
and `using` block; the deltas are what was compared. `python3 tests/test_diffing.py` green.

**Two small things for Windows, not touched here because both change recorded values
during a prune.** hexdbg's refusal "reading a field of a a string this evaluation built…"
doubles the article: `interp.rs` says "a field of a {}" and `ValueKind::describe` already
starts with "a". One word, and every entry carrying the text re-opens when it changes, so
it belongs with M3b's triage. And the `get_runtime_src.py` warning reads "this box has no
10.x" whenever `dotnet` is simply not on PATH; naming the reason would save a minute.

### The job, written 2026-09-13 (Windows, evening), after M2a and M2b — **run through step 5 on 2026-09-14; the rest is the section above**

**It is the same shape as the job below, for the same reason, and the steps below still
apply verbatim — only the milestone has moved.** M2a and M2b both landed on Windows the
evening of 2026-09-13 and together made about 296 more adjudication entries stale on this
box. As before, they cannot be pruned from one platform's view, so the prune is blocked on
you.

**One thing is different this time, and it is the reason to read the numbers rather than
the totals.** A Windows-only stale report now reads **546**, but 250 of those are *your own*
`linux-arm64` platform-axis judgements from 2026-09-13, which name `.frames` paths a win-x64
run does not have and cannot match here by construction. They are not stale; they are
scoped to a platform this box is not. Pruning against a Windows archive alone would delete
the work you did yesterday. The three-platform rule is exactly what prevents that — this is
the first time it has had a large, concrete set to protect, so do not be tempted to relax
it because the total looks big.

**Do steps 1-6 below exactly as written** (the sharpdbg pin note still applies), then run
`python -m difftest.stale` across all three archives. Expect it to prune far fewer than 546.

**Carry `difftest/captures-win-x64.zip`, re-packed 2026-09-14 18:48 after M3a.** The copy
you unpacked on 2026-09-13 is one engine generation old, and the three-archive prune has the
no-older-than-the-engine precondition on every platform. Tell it by content, not by name: 37
scenarios, `asynciter/_meta.json` taken `2026-09-14T05:39:35Z`, runtimes ending `10.0.1`.
Unzip it over `difftest/captures-win-x64` before the prune. `noted` carries text, not files,
so it is a USB stick or a cloud folder.

**Two fetch steps were added on 2026-09-14 and a fresh pull needs them**: `python
tools/get_runtime_src.py` (a pinned sparse checkout of CoreLib and `coreclr/debug`, 39 MB,
needs `git`) and `python tools/fetch_idl.py`, which re-fetches by itself because the IDL is
pinned now where it used to read `main`. Neither is built from, so neither blocks the dump;
`bindings.rs` is committed already regenerated at the pin. **Expect the pin to warn**: it
names 10.0.1 and you run 10.0.11, which is the tool saying the source it holds is not the
CoreLib your debuggee runs. `--version 10.0.11` reads yours into its own directory. Do not
bump the shared pin to silence it — see the header for why.

**And there is a two-platform question waiting for you that only the Mac can settle**, now
that reading CoreLib source is possible: resume item 6 records that this file's explanation
for `nc-nojmcasyncstepping`'s 21 sharpdbg divergences ("CoreLib moved between 10.0.11 and
10.0.12") does not survive a diff of the two trees, which are identical in `Thread.CoreCLR.cs`.
Those entries are recorded `expected` on that reading. Check it deliberately rather than
re-deriving it in passing, and do not bulk-change anything on my say-so.

**Also worth checking while you are there, and it needs a second platform to be worth
anything:** M2 runs real debuggee IL for the first time, so the getter path has never been
exercised on arm64 or on macOS's runtime — and M2b runs it on *CoreLib's own* getters, on
every object expansion in the suite. Two things would be worth more than a green row.
`nc-evaluate`'s `static_i_p_parent` / `static_i_p_child` agreeing with netcoredbg on a
second platform, the same argument the M1b agreement carried. And `System.Exception`'s six
answered rows agreeing there too: CoreLib's IL differs between patches (this file already
records `Thread.StartCallback()` moving line between 10.0.11 and 10.0.12), so a getter we
interpret correctly on one patch is not automatically correct on another, and the six rows
are the cheapest place that would show.

### The job, written 2026-09-13 on Windows — **DONE 2026-09-13 the same evening**

**All eight steps are done and pushed; do not re-run them.** Results are in the header at
the top of this file. In short: sharpdbg built at the pin (`--update` deliberately not
run, see the header), `cargo test` 146 green, the suite re-dumped green at 37 of 37 with
zero untriaged, `--docker` re-dumped `linux-arm64` green at 37 of 37, and the prune
deleted 825 stale entries over three same-generation archives, leaving 0 stale and all
three archives green. 16 stale *rules* are left for a person — the header says which and
why two of them must not be deleted. **Windows was unblocked by this and did start M2 the
same day; M2a is done. The current Mac job is the section above this one.**

The original job list follows, kept because it records why each step was ordered the way
it was.


**Why you are being asked.** Phase 3's M1 and M1b landed on 2026-09-12 and closed 580
recorded divergences. Their adjudication entries are still in the tracked files, matching
nothing. 1,085 of them are stale on Windows. They cannot be pruned from one platform's
view, because an entry is keyed on the pairing and both values and can be right on one
platform only — so the set that is safe to delete is what **no** platform's captures
match. This box has a current archive; yours is from 2026-09-09, four engine milestones
ago. **You are the missing half of the prune, and Windows is holding M2 open until it is
done.**

**Do these in order. Stop and report if a step is not green — do not carry on to the
prune, which is the step that deletes things.**

1. `git pull`. You are getting M0, M1, M1b and this note.
2. `export DOTNET_ROOT="$HOME/.dotnet"; export PATH="$HOME/.dotnet:$PATH"` — the .NET 10
   SDK is user-local on that machine.
3. `python3 tools/get_sharpdbg.py --update`, and check `refs/sharpdbg-version.txt` still
   says `293d77f` first. `refs/` is per machine and is not in the pull.
4. `cd hexdbg && cargo build --release && cargo test`. **`--release`, not a plain
   `cargo build`** — difftest prefers `target/release/hexdbg.exe` and a stale release
   binary makes the whole suite diff code that is no longer there, and come back green.
   `cargo test` should be **145**.
5. `cd ../difftest && python3 -m difftest.run scenarios/*.json scenarios/ported/*.json --dump captures-osx-arm64`.
   This replaces the 2026-09-09 archive, which is the entire point; the old one is in
   `captures-osx-arm64.zip` if you want it.
   **Expect re-openings.** Windows saw 83 on the same engine change and triaged them into
   four classes. Most are already judged in the tracked files and should come back green
   here, but anything platform-specific is new and is **yours to triage per class: one
   cause, one note, one verdict.** Do not bulk-accept a run under a single note. If a
   class is ambiguous, leave it untriaged and say so in the report — an untriaged entry is
   a question, a wrongly-blessed one is a lie the harness will repeat.
6. `python3 tools/ci_local.py --docker` for the `linux-arm64` arm, which is native arm64 on
   that machine. **Budget an hour-plus if the SDK base image has to be pulled again.**
   Dumps to `captures-linux-arm64`.
7. **The prune needs all three archives on one machine, and the Windows one is not in
   git** — `captures-*` is gitignored, and that is deliberate: git is not the transport for
   these. `difftest/captures-win-x64.zip` (0.35 MB, packed 2026-09-13) has to travel by USB
   stick or a cloud folder. Unzip it beside the other two, then:

   ```
   python3 -m difftest.stale captures-win-x64 captures-osx-arm64 captures-linux-arm64
   ```

   **Read the report before pruning.** The platforms it covers are printed at the top; if
   it says one platform only, an archive did not land where you think it did. Then, and
   only then, the same command with `--prune`.
8. Commit the pruned adjudication files and push. Windows pulls and starts M2.

**Two things the tool already protects you from; do not re-derive either.** An entry under
a pairing that run never compared — an unavailable arm, a self-check with nothing to say —
is counted **unjudged**, not stale, and is never pruned, so a missing `net9.0` arm makes
your archive thinner rather than dangerous (`diffing.py` `stale()`). And `--prune` never
touches a `flaky` entry or a rule: a rule that matches nothing is reported for a person to
delete, because only its author knows whether it is dead or a typo.

**If the .NET 9 runtime is missing on that box**, the `net9.0` arm reports unavailable
rather than failing, which is a thinner run that still looks green. Worth installing so
your archive is as strong as the Windows one, but it will not corrupt the prune.

---

**Done 2026-09-02 night: `hexdbg/` builds, tests and runs the whole suite green on
macOS/arm64.** The list that used to be here is finished; what it found is in
`difftest/README.md` "hexdbg on macOS/arm64: the first run" and the summary at the top.

```
git pull
export DOTNET_ROOT="$HOME/.dotnet"; export PATH="$HOME/.dotnet:$PATH"   # .NET 10 SDK is user-local there
python3 tools/get_sharpdbg.py --update   # refs/ is per machine: check refs/sharpdbg-version.txt says 293d77f first
cd hexdbg && cargo build --release && cargo test
cd ../difftest && python3 -m difftest.run scenarios/*.json scenarios/ported/*.json
```

Still open on this machine, in order:

1. ~~**Crossdiff**~~ **done 2026-09-05, triaged on Windows the same day, the Mac's half
   done 2026-09-09** (the top of this file). **What is left needs the Windows zip:**
   * Unzip the re-packed `difftest/captures-win.zip` (**2026-09-05 10:00, the whole suite
     re-dumped in one run; it was not on this box on 2026-09-09 — check it is the right
     zip by `ls captures-win/members` after unzipping**) over `captures-win`. Then
     `python3 -m difftest.crossdiff captures-win captures-osx-arm64` should be green
     apart from archive skew that the zip removes: on 2026-09-09, against the Sep 4
     archive, the untriaged pairings were `shapes`/`stepping`/`graphs` hexdbg (values
     `DebuggerDisplay`/`DebuggerBrowsable`/`$exception` moved), `graphs` and
     `nc-exceptionbreakpoint` on every arm (the old CRLF spelling), and nothing else.
     Anything left after the zip is a real platform finding.
   * Then `python3 -m difftest.stale captures-win captures-osx-arm64 captures-linux-arm64`
     and prune what is left: `threads` (2, recorded on Windows from the four-thread shape)
     and `nc-nojmcexceptionbreakpoint` (316 on 2026-09-09, `$exception` children lists
     carrying Windows `_watsonBuckets` values) should both go to zero with the zip; if
     they do not, they are stale for real and `--prune --only` them.
   * ~~Run `nc-nojmcasyncstepping` twice more~~ **done 2026-09-09, stable, 19 `expected`.**
   * ~~The 108 the Sep 5 report listed~~ **pruned 2026-09-09.**
2. **The `linux-arm64` row is real now**: `python tools/ci_local.py --docker` builds the
   image (Rust, dbgshim for the container's arch, the two oracles from a bare clone) and
   runs the suite with all three arms, dumping `difftest/captures-linux-arm64`; 32 of 32
   green from the dump on 2026-09-02 night, findings in `difftest/README.md` under
   "hexdbg on macOS/arm64: the first run"; **re-run 2026-09-09, 36 of 36 green from the
   dump, the archive and its zip are that run's** (the Sep 2 one is
   `captures-linux-arm64-2026-09-02.zip`). Budget an hour-plus when the SDK base image has
   to be pulled again. **Open from it, in order:**
   * ~~**hexdbg `nc-variables` on linux-arm64, seen once**~~ **explained and fixed
     2026-09-03**: a harness bug (`wait_event` delivered one `stopped` twice when the
     adapter wrote it before the step response) plus hexdbg's ordering; README "A stopped
     event delivered twice". Confirmed by a second logged full-suite container run from the fixed commit under host load: 31 of 32 green, zero such answers, and the DAP log shows one `stopped` per resume in every hexdbg session. The scratch archive of that run was not kept; `captures-linux-arm64` is still the 2026-09-02 one.
   * ~~**sharpdbg's stack-less stops on Linux**: take a sharpdbg DAP log in the container
     for `nc-stepping` and report upstream (MattParkerDev/sharpdbg) with it.~~ **Tried
     2026-09-09 and it did not reproduce**: a full container run with
     `DIFFTEST_DAP_LOG` on had zero stack-less stops on every scenario (README "The
     platform axis, the Mac's half"). Not filed; the entries are pruned so a recurrence
     goes red, and the next red `--docker` run should be re-run with
     `DIFFTEST_DAP_LOG=some/dir python3 tools/ci_local.py --docker` and the sharpdbg
     `.jsonl` for that scenario attached to the report. The linux archive is now
     2026-09-09's (35 of 36 green from the container, all 36 from the dump).
3. The pre-push hook is installed here (`--install-hook`, 2026-09-02). **It blocked the
   2026-09-02 push unnoticed** (`exec python`, and a stock Mac has only `python3`), so that
   session's two commits reached `origin` only on 2026-09-03; the hook now prefers python3.
   After a push, check `git log origin/main..main` is empty.
4. Then "Do these next" item 0, as on Windows.

Facts that cost time on this run, not to rediscover: `refs/` and `tools/netcoredbg/` are
per machine, so a pin bump on one box leaves the other's oracle stale (sharpdbg here was
still `c182eb2` and exited on every `setVariable` until `--update`); `timeout` is not on
macOS; `sample PID 1 -file OUT` on both the debuggee and hexdbg is the fastest way to see
who is waiting for whom when a stop never arrives.

## Resuming on Windows

### Written 2026-09-18 on Windows, after M4 — **THIS IS THE CURRENT ONE; the lists below it are history**

"Let's resume" on Windows means this, in order.

1. `git pull`. Then `cd hexdbg && cargo build --release && cargo test`: **197** (191 was the
   item 11 and item 12 number, which the Mac measured twice; M5's lambda half added six arena
   tests on 2026-09-19). `--release`, not plain — the difftest arm prefers
   `target/release/hexdbg.exe`, and a plain `cargo build` leaves an older release binary in
   place while the suite comes back green.
2. `cd ../difftest && python -m difftest.run scenarios/*.json scenarios/ported/*.json
   --from-dump captures-win-x64` must be **38 green, nothing untriaged** (`linq` is the newest). The archive is the
   **M5** generation (2026-09-19, the fourth sitting - all 38 on one DATE, which is the check;
   a full run can straddle an hour boundary), so it is as good as a live run until the engine
   changes. It was re-dumped whole in the item 12 sitting, after the item 11 dump this step
   used to name; the item 12 dump it replaces lasted one sitting. **It is the only archive on
   this engine** - see the zip paragraph below.
3. ~~**Item 10 — `SortedList`'s `E_INVALIDARG`.**~~ **Done 2026-09-18 (third sitting).** It
   was `System.String._stringLength`, which ICorDebug will not read through `GetFieldValue`;
   the account is at the top of this file. The kept advice below is still the right first
   move for the next opaque HRESULT, which is why it stays here rather than being deleted.
   **Next is item 11.**

   **Item 10, as it was written —** `SortedList`'s `E_INVALIDARG`, a diagnosis job before a
   fixing job. `slist["one"]` refuses with `GetFieldValue failed: E_INVALIDARG (0xADDR)`,
   eight rows in `nc-evalarraysindexers`, recorded as a gap whose note says outright that the
   cause is not known. M4's interface dispatch now resolves `IComparable<string>::CompareTo`
   to `String.CompareTo(string)` — before M4 it refused on the interface method itself — and
   the comparison runs into CoreLib's culture path where a field read fails. **Do not assume
   the dispatch is wrong**; that is the hypothesis, not the finding. E_INVALIDARG from
   `GetFieldValue` usually means a field read against a class that does not declare it, so
   the first move is to make the refusal *name the field and the declaring type* rather than
   only the HRESULT — which is worth doing whatever the cause turns out to be, and will
   likely say what the cause is. `values.rs` `field_of` is where the call is made.
4. ~~**Then item 11 — `may_be_uninitialised`.**~~ **Done 2026-09-18 (fourth sitting).** The
   flag is on `Variable`, and the half a reader sees is the refusal: both chain walks keep
   the root's origin and grow the bare null reference into a sentence that names the static,
   names its declaring type and states both readings of a default without choosing. The
   predicted 35 rows re-opened plus one in `nc-evaluate`, re-triaged as two classes, both
   still `gap`. `captures-win-x64` was re-dumped whole on the item 11 binary
   (2026-09-18, one date across all 37, which is the check). The account is at the top of
   this file and in EVALUATOR.md §8 question 3. **Next is M5.**
5. ~~**Then item 12 — a bare E_FAIL must not be reported as "the type has not been
   loaded".**~~ **Done 2026-09-19 (Windows), and it was `CORDBG_E_STATIC_VAR_NOT_AVAILABLE`
   rather than `E_FAIL` on this box.** 31 rows re-triaged, 37 of 37 green, `cargo test` 191.
   `captures-win-x64` was re-dumped whole on the item 12 engine (2026-09-19, one date across
   all 37). The account is at the top of this file. **One thing came out of it and is item
   14**: `Delegate.Target` is blocked on a single `ldsfld` of `System.IntPtr.Zero`.
6. ~~**Then M5 — lambdas and LINQ.**~~ **Both halves done 2026-09-19 (Windows).** The lambda
   half answers `list.Find(v => v > 990)` and its three neighbours, corroborated by sharpdbg.
   The LINQ half added `corpus/Linq` (without a program that uses LINQ, `System.Linq.dll` is
   never loaded and nothing resolves) and three missing C# rules in the binder; `Last`,
   `ElementAt` and `Count()` answer. **The rest of LINQ is blocked by a JIT placeholder, not by
   unfinished work**: the eager operators open with `TryGetSpan` and bottom out in
   `RuntimeHelpers.GetMethodTable`, and refusing is the correct answer under `CLAUDE.md`'s own
   rule. `leave`/`endfinally` and `Value::Boxed`'s reference semantics were **never reached** and
   remain unbuilt — they are still right to do, but they are not what LINQ was waiting on.
7. **Stage 1 BUILT 2026-09-23 (Windows)** — see the top of this file; its "Next on Windows"
   list replaces this step. `Value::Boxed`'s identity was not part of what landed.
   ~~**Then the evaluator-owned heap, or not**~~ **Decided 2026-09-19 (Windows): yes, in two
   stages, split at "intermediate or result" — `EVALUATOR.md` §8 question 8, which is the
   brief.** The rows that force it were counted rather than asserted: **375** entries refuse on
   "the interpreter does not allocate in the debuggee" (152 `nc-exceptionbreakpoint`, 116
   `nc-nojmcexceptionbreakpoint`, 57 `nc-evalarraysindexers`, 20 `nc-evaluate`, the rest across
   four more), plus 93 keyed to `NewString` and 32 to "a string this evaluation built", which is
   the M4 leftover `dict["literal"]`. **Stage 1 is the code to write**: a `Value` variant of its
   own (not a reserved `Ref` range — a variant makes every site that assumed `Obj` means the
   debuggee fail to compile), `write_field` allowed for a local object and still refused for the
   debuggee, local arrays as well as objects or `s.WordCount()` stays refused, an allocation
   budget, and `Value::Boxed`'s reference-identity bug fixed by the same work. **Stage 2 —
   handing a built object back as the *result* — is a separate decision** and is the only part
   that changes what a person is shown; §8 q8 says what it needs. The 375 entries are keyed to
   the refusal sentence stage 1 removes, so **the re-triage is the task**, as item 12's was.
8. **Then output type inference** (C# §12.6.3's second phase): `Select<TSource,TResult>` and
   `OrderBy<TSource,TKey>` can only settle their second type parameter from the lambda's
   **return** type, which means binding the body under the parameter types already fixed and
   reading what it produces. Three rows in `linq` are recorded on it.
9. **Then an array's interfaces.** An SZ array implements `IEnumerable<T>` and `IList<T>`, but
   the *runtime* provides them and there are no `InterfaceImpl` rows to read, so
   `words.Max(w => w.Length)` on a `string[]` never finds an applicable overload and answers
   "No overload for method 'Max' takes 1 arguments" — true of the candidate set, and the
   candidate set is wrong. One row in `linq` is recorded on it.
10. **Nothing to carry.** The Mac finished the M5 platform work on 2026-09-23; adjudications
    travel in git, and the two Unix zips are only needed here if this box wants to crossdiff.
11. **Item 16 — the 10.0.11 runtime on this box**, a measurement rather than code, before the
    `dictis[...]` platform entry can say whose fault the bare `E_FAIL` is. Written 2026-09-22 on
    the Mac; the brief is item 16 under "Do these next".

**Item 12 and both halves of M5 have landed, so the zip has to travel, and nothing else does.
Send the newest one: the archive was re-dumped and re-packed three times on 2026-09-19, and only
the third pack has the `linq` scenario** (38 scenario directories, not 37 -- that is the check).
`captures-win-x64` is re-dumped on the M5 engine and is the only archive on it; the Mac's
`captures-osx-arm64` and `captures-linux-arm64` are an engine behind, and the copies of them
sitting on this box are older still (2026-09-10 — do not diff against them). **Pack
`captures-win-x64`, carry it to the Mac, and let the Mac re-dump osx and linux before any
prune or crossdiff.** Until that happens: no prune from either box, and the crossdiffs would
compare a changed engine against two unchanged ones, which is the confound this file keeps
warning about. Adjudications themselves need no zip — they travel in git, and the 38 platform
entries item 12 re-opens will re-open on the Mac by themselves.

**What the Mac did on 2026-09-18 and 2026-09-19, so this box does not redo it**: the
three-platform prune (1304 entries) and the whole platform axis (344 rows, all three
crossdiffs green). Both are committed.

**Two standing method notes, both of which cost time this milestone:**

- **Do not edit sources while a dump or a suite run is going.** The captures are safe — only
  a build replaces the binary — but every scenario after the first edit prints the harness's
  stale-binary warning, which buries the one case where it is real.
- **A green run does not mean the binary under test is the one you changed, and it does not
  mean the change was exercised.** Check the binary for a string only the new code has
  (`grep -c "Cannot apply indexing with \[\]" hexdbg/target/release/hexdbg.exe`), and grep the
  run log for the new sentences. On 2026-09-17 a green run measured nothing at all.


### Written 2026-09-15 on the Mac — done that day on Windows; kept as history

"Let's resume" on Windows means this, in order. Nothing has to be carried by hand: the
prune is in git, and `difftest/captures-win-x64` on that box is already the current
archive (taken 2026-09-14, post-M3a).

1. `git pull`. You are getting three Mac commits: the CoreLib line finding (`691d0a2`), the
   sharpdbg pin (`fad1f5f`) and the prune (`9ab254e`). Nothing under `hexdbg/` changed, so
   the engine there is current; `cargo build --release && cargo test` should still be 166.
2. `python tools/get_sharpdbg.py`, once. It now checks the checkout out at the committed
   `PIN` instead of trusting `refs/sharpdbg-version.txt`, and must print
   `sharpdbg: 293d77f008e3… 2026-09-02 ⬆️ Bump version`. If it moves the checkout, that
   is the tool doing its job; do not run `--update`.
3. `cd difftest && python -m difftest.run scenarios/*.json scenarios/ported/*.json --from-dump captures-win-x64`
   should be 37 green with the pruned files, the way it is here from all three archives.
   A live run is not needed before starting work.
4. **Then M3b, item 7 under "Do these next".** Two one-line fixes go into its first
   triage, because each changes a recorded value: hexdbg's refusal "reading a field of a
   a string this evaluation built…" doubles the article (`crates/cil/src/interp.rs` says
   "a field of a {}" and `ValueKind::describe` already starts with "a"), and
   `get_runtime_src.py`'s warning says "this box has no 10.x" whenever `dotnet` is merely
   off PATH.

**Zips: none needed on Windows now.** The Mac holds `captures-osx-arm64.zip` (asynciter
taken `2026-09-14T17:27:01Z`, runtimes ending 10.0.11) and `captures-linux-arm64.zip`
(`2026-09-15T01:58:28Z`, 10.0.12), both on the M3a engine, if a crossdiff against them is
ever wanted. **The next prune — after M3b lands — needs all three archives re-dumped on
the M3b engine again**, so that will be the Mac's job once more and the Windows zip will
travel then, not now.

**The 2026-09-03 office session did the four steps that used to be listed here** (pull,
rebuild and test, the complete `captures-win` refresh, the eight remaining arms), and the
2026-09-04 session did function breakpoints; the summary at the top has the results.
**Next Windows session (2026-09-11): kick off Phase 3.** Read `hexdbg/EVALUATOR.md`, then
its §9 checklist in order: (1) the 2,517 broken down by expression kind, read-only, and
§5's M2–M4 order set from the counts; (2) §8's open questions answered in the file; (3) M0,
the skeleton, one pair of hands: `crates/csharp-expr`, `crates/cil`, the `Memory` trait,
the arena implementation, `tools/roslyn-oracle/`, the parser corpus, suite untouched and
green; (4) only then the fan-out of §6. The older list below still applies where it is not
struck through.

1. `git pull`; rebuild and test the engine if anything under `hexdbg/` changed on the Mac
   (`cd hexdbg && cargo build --release && cargo test`, 47 tests).
2. ~~If the Mac's `captures-osx-arm64.zip` was carried here, unzip it beside
   `difftest/captures-win` and run the crossdiff~~ **done 2026-09-05; both archives are
   unzipped in `difftest/` here, and `captures-win.zip` is re-packed for the trip back.**
   ~~The Mac re-packed `captures-osx-arm64.zip` again on 2026-09-09 (21:03) and
   `captures-linux-arm64.zip` too: carry both here, unzip, and run the three-archive
   crossdiff and `stale`~~ **done 2026-09-10, and the crossdiff was not green: see the
   top of this file. The linux platform axis had never been triaged at all, and the stale
   report over pre-`views` archives was a trap.** Both Mac archives are unzipped here now.
   **Still owed to the Mac: `captures-win.zip`, re-packed twice on 2026-09-10** (the
   second time after `SortedList<K,V>` landed) and now the only archive anywhere with
   `views`, the post-`5c8b029` evaluator and the `SortedList` view. Tell it by content,
   not by name: 37 scenarios, `views/_meta.json` taken `2026-09-10T11:09:03Z`. The Mac's
   remaining prune and crossdiff are still blocked on it, and it should re-dump its own
   suite from this engine once it has the code, so the three archives are one generation
   again.
3. Then, with every `--all` surface captured and the stale report built, the next work
   is one of: the porter's one-stop fallback (a breakpoint-only chain asserting a single
   hit still drives one marker; ~~`VSCodeTestSrcBreakpointResolve`~~ **ported
   2026-09-05**, see the top of this file); or Phase 2 (value presentation: ~~`$exception`~~
   ~~`DebuggerDisplay`~~ and ~~`DebuggerBrowsable`~~ **all done 2026-09-05**; next
   ~~**collection views and a `Raw View` node**~~ **done 2026-09-06** (and 2026-09-10
   measured that `Shapes.Bag` needs the proxy, Phase 3, not a `Raw View`) — then
   `$exception` in `evaluate`. **`DebuggerTypeProxy`
   moved to Phase 3**: a proxy's members need the proxy constructed, which is a func-eval),
   which is where the largest recorded `gap` classes on hexdbg now sit. File the **eight**
   unfiled sharpdbg reports if they have not been — the State table's "Open" row lists
   them, and three are drafted (thread list, now with its platform line; silently passed
   conditions; breakpoints bound into a same-named file in another folder). ~~The stale prune is the Mac's~~ **pruned on the Mac 2026-09-09 (108); what is left needs the two zips exchanged**, and the `PLATFORM linux-arm64` entries are
   current there, not stale, so do not `--prune` from two archives on this box.

A full four-arm dump of the suite takes about 32 minutes here; run it alone, since load is
what provokes the recorded `stepping` race.

```
git pull
python tools/get_netcoredbg.py                 # picks win64 by host, pinned to 3.2.0-1092
python tools/get_sharpdbg.py                   # needs a .NET 10 SDK
git clone --depth 1 https://github.com/Samsung/netcoredbg.git refs/netcoredbg   # porter only
cd hexdbg && cargo build --release && cargo test && cd ..
cd difftest && python -m difftest.run scenarios/*.json scenarios/ported/*.json
```

`refs/` and `tools/netcoredbg/` are fetched, not committed, so a fresh checkout needs the
steps above before the suite will run. The `net9.0` arm needs the .NET 9 **runtime** as well
as the .NET 10 SDK; without it that arm reports unavailable rather than failing, which is a
thinner run that still looks green.

**Building the engine** (Windows and macOS/arm64 both verified; Linux not yet):

```
python tools/fetch_idl.py                       # only to re-run tools/gen_cordebug.py
cd hexdbg && cargo build --release && cargo test
```

`cargo test` needs `dotnet` (it builds `corpus/Basics` if it is not built) and **dbgshim**:
`icordebug::shim::locate` looks at `$HEXDBG_DBGSHIM`, beside the binary, then the NuGet
cache `~/.nuget/packages/microsoft.diagnostics.dbgshim.<rid>/` — the S0 spike restored
it there on both machines (9.0.661903; no 10.x exists and the 9.0 shim drives .NET 10).
The difftest adapter finds `hexdbg/target/{release,debug}/hexdbg[.exe]` by itself.
`hexdbg --log FILE` writes the whole DAP conversation, which is the first thing to reach
for when a capture looks wrong.

**The cross-platform axis is the reason to care about running it there.** The Mac's captures
were not archived, so take a fresh pair:

```
# on each machine (dumps to captures-<host rid> by itself)
python tools/ci_local.py --suite
# then, with both archives on one box -- --pack zips one for the trip
python tools/ci_local.py --crossdiff captures-win-x64 captures-osx-arm64
```

That compares each arm against **itself** across platforms, which is the one question
running the suite on both machines cannot answer: two debuggers that both changed behaviour
on a platform still agree with each other and both rows stay green.

Two things the port left open:

* `tools/get_sharpdbg.py` builds from source, so the second oracle needs a .NET 10 SDK on
  any machine running the suite -- remember when §6.4's CI matrix is written. The port
  also needs `refs/netcoredbg` cloned, and `refs/` is fetched, not committed.
* **Nothing in Phase 0 asserts an independently correct value.** Differential testing
  cannot catch every arm being wrong the same way. netcoredbg's expected values were
  deliberately not ported (they are netcoredbg's own answers, bugs included), which makes
  the hole visible rather than papered over. A golden-value mode is a different kind of
  test and is not built.

## State

| | |
|---|---|
| Decisions made | Own project. Fresh engine. netcoredbg = oracle + test donor. Agent-first architecture. **Engine language: Rust** (`WHY-RUST.md`). |
| Spike S0 | **Complete.** Both arms built, measured cold, Linux and macOS/arm64 smoke tests passed; arm64 ABI validated and attach-to-running proven. |
| Phase 0 | **Nearly done.** Two oracles diffed on two platforms; §6.1/§6.2/§6.3/§6.4/§6.5 done — 26 of netcoredbg's 28 DAP tests ported and triaged (`VSCodeTestSrcBreakpointResolve` on 2026-09-05), **37 scenarios** (`display` and `members` added 2026-09-05, `views` 2026-09-06), all adjudicated, all green on Windows; macOS/arm64 and linux-arm64 re-dumped 2026-09-09 from the Sep 5 engine and green at 36, the `views` scenario not yet dumped there; every `--all` surface captured plus source path resolution; the platform axis ran on real archives 2026-09-05 and was triaged the same day (548 divergences under 25 pairings: seven rules, 85 entries), the last class of 19 judged from the Mac 2026-09-09; 378 stale entries pruned over three archives the same day, and **the rest — 825 more — pruned on the Mac 2026-09-13 once all three archives were re-dumped onto the post-M1b engine; 0 stale entries remain and 16 stale rules are left for a person**. §6.6 (release automation) is the only untouched item. |
| Phase 1 | **Started 2026-09-01; milestones 1–3 delivered the same day; the stepper rebuilt 2026-09-02, async-aware the same night.** `hexdbg/` builds and is the third arm: all 7 hand-written scenarios plus seven ported evaluation tests and all four ported stepping tests (342 steps, every one on netcoredbg's marker, async continuations and step-outs included, no func-eval) green with it, eighteen scenarios, ~5,000 divergences adjudicated against it. Design in `hexdbg/DESIGN.md`. As of 2026-09-04 all 33 scenarios (one new, `threads`) run it green, and every surface the `--all` ports are about is implemented: exception filters, function breakpoints, the thread list, conditions and the breakpoint script, breakpoints into a running process, attach. The stale-entry report is in (`run.py --stale`, `difftest.stale --prune`). 2026-09-05: hexdbg resolves a breakpoint's document and binds one method per line as netcoredbg does. **Phase 1 is finished**; everything since is Phase 2. |
| Phase 2 | **Started 2026-09-05** with `$exception` in `Locals` (56 obsolete gaps pruned; netcoredbg's property func-evals found mutating the exception's lazy fields, `gap` on netcoredbg), then **`DebuggerDisplay`** and **`DebuggerBrowsable`** the same day, each with a corpus program and scenario of its own measured against sharpdbg first. Seven sharpdbg defects and one invisible eighth found; a display fragment needing func-eval falls back to `{Ns.Type}`; netcoredbg's recorded "honours none of the three" corrected to fields only. **`DebuggerTypeProxy` is Phase 3** - a proxy's members need the proxy constructed. **2026-09-06: collection and dictionary views with a `Raw View` node** (`engine/src/collections.rs`, a hardcoded table for the array-backed BCL layouts, falling back to the raw expansion for anything else; paged the DAP way, not bucketed), and off the back of it **`list.Count` and `list[i]` evaluate without a func-eval** - positional indexing only for `List<T>`, since `d[0]` on a dictionary is a key lookup. A ninth sharpdbg defect and one hexdbg bug (an accessor lookup stopping at a generic base) came out of it. **2026-09-10: `SortedList<K,V>` in the table** (`Layout::Parallel`; the slot past `_size` measured stale and left unread), and the object-level `Raw View` measured *out* of the list: sharpdbg's honours `Never` too and is the escape from a proxy, so `Shapes.Bag` waits on Phase 3. **37 scenarios green, `cargo test` 47.** Next: hex/decimal formatting, `$returnValue`, `$exception` in `evaluate`, a `Static members` node (entangled with the property gaps at the same paths) — and Phase 3, where 2,517 of the recorded gaps sit. |
| Open | Nothing blocking. sharpdbg#47 and #48 fixed upstream and the pin bumped to 0.1.17 (2026-09-02); #49 and #50 filed 2026-09-03 (user-unhandled filter; inner exceptions), both still open. **The nine-finding backlog was filed on 2026-09-07 as sharpdbg#51 to #59**, one issue per cause, corpus shapes as the repro: #51 `DebuggerDisplay` rendering (six defects), #52 `stepIn` entering attributed methods, #53 a nested value going through `ToString()` (the `box of {Value}` fragment and the dictionary view are one root cause, so they went together), #54 a breakpoint condition that fails to evaluate passed silently, #55 `RootHidden` not lifting an object, #56 a throwing `DebuggerTypeProxy` constructor, #57 breakpoints bound by file name, #58 a captured parameter listed twice, #59 the thread list. **Nothing was sent as a PR**, deliberately: the maintainer implements from a precise diagnosis himself (sharpdbg#42, where a posted patch was reimplemented by him within the hour), and writing the oracle's fix ourselves would cost the independence `CLAUDE.md` protects, most of all on the presentation surfaces hexdbg is diffing right now. **netcoredbg filed 2026-09-10 as netcoredbg#238 to #250**, thirteen causes, the exception-mutating getters first (README "Reported upstream"); one maintainer, answers nearly everything, fixes slowly, so expect replies before fixes. Nothing is now blocked on a decision. |

## What difftest has already measured

Full write-up in `difftest/README.md`. Adding sharpdbg took the six hand-written scenarios
from 0 divergences to **441**, all adjudicated — 197 `gap` (real, one arm worse,
deliberately not blessed) and 244 `expected`. The ported corpus adds **1,502 more**, also
all adjudicated. Do not re-derive these:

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

From the ported corpus, triaged 2026-08-31:

- **`error: 0xADDR` is netcoredbg's most common failure message** — 207 divergent paths
  where both arms fail and only sharpdbg says why. Under §5 that is worse than a wrong
  answer: an agent cannot tell a syntax error from a type error from an unsupported
  feature.
- **netcoredbg stops checking an expression once a `?.` short-circuits.**
  `methodCallTest2Null?.member.Calc2()` returns `null` for a member that does not exist.
- **An expression that throws is reported as a successful evaluation** by netcoredbg, with
  the exception object as the value (52 paths); sharpdbg errors instead. Neither contract
  is usable — our engine must answer `success: false` with the exception type and message.
- **Three netcoredbg type errors on values it gets right**: `sizeof(T)` typed `uint`,
  `1u + 1` typed `long`, and `?.` results not lifted to `Nullable<T>`. Diffing `type` as
  well as `result` is what caught them.
- **sharpdbg cannot index a multi-dimensional array at all**, does not substitute type
  parameters when resolving a generic call, cannot call a method on a string literal, and
  shows a lambda's captured locals as `CS$<>8__locals0` rather than by the user's names.
- **A stray `stopped` event with an empty stack, from sharpdbg, roughly 1 run in 8**, was
  shifting every later stop in `nc-evaluate` by one and making the whole comparison
  meaningless. `capture.py` now skips such an event and counts it in `stops_without_stack`;
  the count is part of the capture, so it still diverges exactly once, and it is
  quarantined as `flaky`. Negative controls in `tests/test_diffing.py`.
- **A claim in `difftest/README.md` was wrong and is corrected there**: netcoredbg failing
  `dictis["four"]`, `lists[4.4]` and friends is *not* an evaluator gap widening to
  indexers. Those are negative tests, both arms fail, and the finding is that only sharpdbg
  says why.

From the stepping scenario, 2026-08-31:

- **netcoredbg's `stepIn` does not enter a property getter, and the control experiment
  says it is not a just-my-code policy.** Stopped on `total += box.Value;` it lands on the
  *next statement*, having run the getter without showing it; sharpdbg steps in and back
  out. Re-run with `justMyCode: false`, netcoredbg is identical -- so it is unconditional,
  a DAP client cannot ask for the other behaviour, and an agent carried silently past the
  accessor it asked to enter is the §5 shape again. `just_my_code` and `stop_at_entry` are
  now scenario knobs; the ported stepping tests will need both.
- **A step script can walk onto a breakpoint the run has not reached yet**, and then
  continuing never fires it. The capture's stop budget accounts for that now; unaccounted
  it waited out a timeout for a stop that could not come.
- **`stops` are keyed on their `marker` in the differ**, the way `variables` are keyed on
  their name. When the arms did not stop in the same places, positional descent compared
  `before_loop` against `call_local`: keying it cut the stepping scenario from 136
  divergences against sharpdbg to 51, and none of the 85 that went away were about a
  debugger.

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
- **M4 Pro MacBook Pro** — 14 cores, 48 GB, macOS 26.6.2, SIP on. Used 2026-08-31 for
  the arm64 ABI validation below; that question is now closed.

**What the Mac was uniquely needed for**, and what came back. Nothing else could
substitute, because these are properties of the platform and the instruction set, not of
the code:

1. **arm64 ABI validation of the hand-built COM layer — done 2026-08-31, PASSED.**
   Every ICorDebug vtable, thunk and callback in `spike-s0/src/harness-rust/` had only
   ever executed on x86-64. `extern "system"` is a different calling convention on AArch64
   (AAPCS64), and the four `ICorDebugManagedCallback` vtables mscordbi calls *into* are
   exactly where an ABI mismatch would have landed. It did not: same checksum as x86-64.
   `osx-arm64`, a ROADMAP §0 target platform, is validated.
2. **ROADMAP §6.5 — macOS signing / entitlements — done 2026-08-31, and §6.5's premise
   was wrong.** It assumed a debugger needs `com.apple.security.cs.debugger` (or root) and
   `task_for_pid`. **Managed debugging needs none of it** — see the run notes below for the
   FIFO transport that explains why. **ROADMAP is corrected in place: §0, §6.5, §6.6, §7
   and §10.8 all now say so, and §6.9 records the whole run.** The entitlement only ever
   mattered for native/mixed-mode work that wants the task port; the hardened-runtime and
   notarization half of §0's claim survives and moved to §6.6 as release work.
3. **`linux-arm64` by proxy — mostly answered.** A working AArch64 arm now exists, which
   was the evidence wanted that the fourth target platform is reachable. What it does not
   cover is Linux's own `find_coreclr` path on arm64, which is `/proc/<pid>/maps` and
   arch-independent, so the remaining risk there is small.

**Not** a reason to use it: comparing M4 timings against the Windows numbers. Different
OS, different ISA, different memory system — and the ratio is already known not to be
condition-invariant. Any numbers from there are a fresh baseline, never a comparison.

**DONE, 2026-08-31 — the arm64 question is answered YES.** `spike-s0/mac-smoke.sh` ran on
the M4 Pro and produced checksum **`0x75D522212143DBAA`**, identical to Windows and Linux,
with `values=7669 objects=512 fields=4091 elements=3577 strings=2045 failures=0`. The
hand-built ICorDebug vtables, thunks and the four managed-callback vtables mscordbi calls
*into* are correct under AAPCS64. The Rust arm also compiles clean for arm64, no warnings.
Full output and the two findings below are in `spike-s0/mac-smoke-result.txt`.

Fresh baseline for that machine **only** — never compare it with the Windows numbers:
median 150.5 ms / p95 152.1 ms / peak RSS 18.8 MB, confirmed by a second run at 150.9 ms.
Taken **on battery**, and note the run is dominated by mscordbi, not by our code.

Two things it turned up, both already acted on:

* **A macOS-only bug in `proc.rs`, fixed in this session.** The first run failed
  `CreateVersionStringFromModule: 0x80070002` after naming the *8.0.18* runtime for a
  debuggee running 10.0.11. `find_coreclr` did `lsof_coreclr(pid).or_else(installed_coreclr)`,
  so the on-disk fallback answered the **first** poll of `wait_for_coreclr`'s 20-second loop
  — the wait never waited, and dbgshim got a module that was not in that process. Second,
  `installed_coreclr` sorted whole paths, so the *root* decided instead of the version.
  Neither could fire on Windows or Linux: both read the real module list and have no
  fallback. **"Not loaded yet" and "cannot look" must stay distinct.**
* **ROADMAP §6.5's wall is not where §6.5 expected it.** Managed debugging needs **no
  entitlement, no sudo, no Developer mode**, ad-hoc linker-signed, SIP enabled. On macOS the
  CLR debugger transport is a pair of named FIFOs in `$TMPDIR`,
  `clr-debug-pipe-<pid>-<starttime>-{in,out}`, mode 0600, created by *every* .NET process —
  so it is gated by same-user file permissions, not by `task_for_pid`. Probed separately,
  `task_for_pid` on a foreign same-user process returns `KERN_FAILURE` unentitled; re-signed
  ad-hoc with `com.apple.security.cs.debugger` it *blocks on an interactive taskgated
  dialog*, because `DevToolsSecurity -status` reports Developer mode disabled
  (`sudo DevToolsSecurity -enable` is the one-time fix). **Conclusion: the entitlement is
  needed only for native/mixed-mode work that wants the task port.** Still unverified: the
  harness only ever *spawns* its debuggee, so attach-to-running was a prediction. **It is
  now a result: `harness-rust --attach <pid>` against a process started by a different
  parent produces the same checksum `0x75D522212143DBAA`, with no entitlement and no
  sudo.** The prediction held, and §6.5 is closed rather than merely answered.

**Phase 0 now runs on macOS/arm64 too, 2026-08-31.** Not just the spike: the whole
differential suite — both oracles, all thirteen scenarios, hand-written and ported —
against netcoredbg 3.2.0-1092 (the osx-arm64 build of the baseline release) and sharpdbg
`c182eb2` built from source here. **2,101 divergences, every one adjudicated, zero
untriaged.** The ported corpus totals **1,502, identical to the Windows figure**, which is
the strongest single statement available that a judgement recorded on one platform is
still the right judgement on another.

The suite was never Windows-only; it only looked that way. `tools/get_netcoredbg.py` was
win64-only with a hardcoded `F:\` destination, and upstream in fact publishes a build for
every ROADMAP §0 target platform, `osx-arm64` included, in the very release §3 baselines
against. It now picks by host and pins to `3.2.0-1092` instead of tracking
`releases/latest` — a moving oracle silently invalidates recorded findings.

**What the platform axis found, and it was not about a debugger.** Two untriaged
divergences in `graphs`, both an exception's rendered value. `normalize.py` stripped an
absolute path only when the string *was* a path, and an exception value embeds a whole
stack trace — so `F:/…/Program.cs:line 55` against `/Users/…/Program.cs:line 55`, plus
CRLF against LF from `Environment.NewLine`, made every judgement about an exception value
machine-specific. Fixed in `normalize.py` (strip a path anywhere in a string; fold CRLF),
with seven new negative controls pinning both directions — a different file, a different
line and a different module still diverge. The two stale adjudications were re-keyed with
their original `gap` verdict and note. **Judgements are now portable, which is a
precondition for §6.4's CI matrix that nobody had noticed was missing.**

Three macOS setup facts, each of which cost time:

* The `net9.0` arm needs the .NET 9 **runtime** as well as the .NET 10 SDK. Installed
  user-local at `~/.dotnet` alongside the SDK.
* `dotnet-install.sh` overwriting an existing `~/.dotnet` install leaves macOS holding a
  **stale code signature for the muxer's inode**: `dotnet` then dies with `SIGKILL`, no
  output, exit 137, nothing in the system log, and a valid `codesign -v`. `mv dotnet
  dotnet.old && cp dotnet.old dotnet` — a fresh inode — fixes it.
* A netcoredbg fetched over HTTP carries `com.apple.quarantine`, and Gatekeeper kills it
  with SIGKILL too; that surfaces as an adapter that starts and vanishes rather than as a
  permission error. `get_netcoredbg.py` now strips it.

**One new flake, found by running the suite as a suite.** `stepping`'s runtime axis went
untriaged once in seven runs — and only inside a full-suite run, never in five consecutive
runs of `stepping` alone, so it is load-sensitive. The stack *below* an async continuation
is nondeterministic: netcoredbg on .NET 10 sometimes resumes inline
(`Task.RunContinuations`, 12 frames) where .NET 9 comes back on a thread-pool worker
(`WorkerThreadStart`, 5 frames), and sometimes both take the same branch. All 72 blessed
runtime-axis divergences in that scenario live in this one region and are keyed on frame
*values*, so the other branch arrives as 24 untriaged divergences instead of matching.
**Quarantined as `flaky` by two name-scoped rules** on `System.Threading.*` and
`System.Runtime.*` frames, scoped to the runtime pairing. The boundary is the point: the
program's own frames stay value-checked, so a real divergence in the code being debugged is
still visible, and entries are looked up before rules so the common branch keeps its
precise judgement. The frame *count* is deliberately left uncovered — a name pattern cannot
express it, so the race still surfaces once per stop instead of 24 times, which is the same
design as the sharpdbg stray-stop flake: make it visible exactly once rather than hide it.
A third flake for §6.4 to carry, and an argument that a scenario whose judgements are all
value-keyed in a racy region is mis-adjudicated rather than unlucky.

Still open on this axis: the suite *runs* on both platforms, but a macOS capture is never
compared against a Windows one. Two debuggers that both change behaviour on a platform
would still agree and this would not notice. That needs capture archival and a
cross-platform pairing; `difftest/README.md` records it under Known limits.

Setup notes for the next run on that Mac:

```
export DOTNET_ROOT="$HOME/.dotnet"; export PATH="$HOME/.dotnet:$PATH"
cd hexdbg/spike-s0 && ./mac-smoke.sh
```

The .NET 10 SDK (10.0.400, arm64) is at `~/.dotnet` and is **not** on `PATH`; the system
install at `/usr/local/share/dotnet` is 8.0.412 only. `mac-smoke.sh` checks that `dotnet`
exists but not which version, so without those two exports it builds against the wrong SDK.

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
6. **A fallback must not answer a poll.** `wait_for_coreclr` polls until the runtime is
   loaded; macOS's `find_coreclr` had an on-disk fallback behind `or_else`, which answered
   the first poll and defeated the wait. Distinguish *not ready yet* (`Ok(None)`, keep
   polling) from *cannot look* (`Err`, use the fallback). Cost an hour on the Mac's first
   run and cannot reproduce on Windows or Linux.
7. **On macOS, ICorDebug does not use `task_for_pid`.** The transport is
   `$TMPDIR/clr-debug-pipe-<pid>-<starttime>-{in,out}`, mode 0600, so managed debugging is
   gated by same-user file permissions and needs no entitlement, no Developer mode and no
   root.

## Also true and easy to forget

- `tools/netcoredbg/` holds netcoredbg 3.2.0-1092 (the ROADMAP baseline version). It is
  both the S0 control and the first differential oracle for Phase 0 (`ROADMAP.md` §6.1).
- The debuggee multi-targets `net10.0;net9.0` so the runtime can be varied.
- The root repo versions the index and the shared tooling only; `spike-s0/` and
  `difftest/` are each their own repo and are gitignored from it, so a change to
  difftest is committed in `difftest/`, not at the root. `refs/` is fetched, not
  committed.
