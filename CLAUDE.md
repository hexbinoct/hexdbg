# Working in this repo

## Start here, every session

**Read `NEXT.md` first.** It is the resume point: current state, what was just finished,
and the ordered list of what to do next. Then `WHY-RUST.md` (the engine language decision),
then `ROADMAP.md` (the plan). If the user says "let's resume" or similar, that means: read
`NEXT.md` and pick up its next-actions list.

## Do not re-derive recorded findings

`NEXT.md`, `ROADMAP.md` and `difftest/README.md` record measured results and the reasoning
behind them, several of which overturned an earlier assumption. They say "do not re-derive
this" where it matters. Re-measuring one of them costs hours and usually reproduces it.
If you believe one is wrong, say so and check it deliberately — but start from the record.

## Fetched, not committed

A fresh checkout needs these before `difftest` will run:

```
python tools/get_netcoredbg.py     # first oracle; picks the build for the host
python tools/get_sharpdbg.py       # second oracle; builds from source, needs a .NET 11 SDK
git clone --depth 1 https://github.com/Samsung/netcoredbg.git refs/netcoredbg   # porter only
python tools/fetch_idl.py          # ICorDebug headers, for the spike's vtable tooling
python tools/get_runtime_src.py    # CoreLib and coreclr/debug source, to read; ~39 MB
```

`tools/runtime_pin.py` is the single pin the last two share, and it must match the runtime
the debuggee executes: reading a CoreLib that is not the CoreLib in the process is a trap
that reads as certainty. Both tools warn when this box's `dotnet` disagrees with the pin.
**The three machines run three different patches** (win 10.0.1, osx 10.0.11, linux 10.0.12),
so on two of them that warning is expected: read your own with `python
tools/get_runtime_src.py --version 10.0.11`, and **do not bump the shared pin to silence
it** — it also governs `fetch_idl.py` and therefore the committed `bindings.rs`.
**Source is for knowing what to expect; the harness is for confirming what the program
does.** When a CoreLib body turns out to be a placeholder the JIT rewrites — and several
are — the right answer is to refuse and say so, not to reimplement what the JIT would have
done.

**sharpdbg needs a .NET 11 SDK installed beside the .NET 10 one** (upstream has targeted
.NET 11 since 2026-11-06; re-pinned 2026-12-10). `global.json` at the root keeps every build
of ours -- the corpus above all -- on a .NET 10 SDK, so installing 11 does not change the
compiler the debuggees are built with; `get_sharpdbg.py` builds from inside its clone, where
sharpdbg's own `global.json` asks for 11. **Do not delete the root `global.json`**: without
it the newest SDK compiles the corpus and every capture moves. A box without the .NET 11
SDK fails `get_sharpdbg.py` with NETSDK1045 and keeps running the *old* sharpdbg build
against judgements recorded for the new one.

`refs/` and `tools/netcoredbg/` are gitignored. The corpus multi-targets `net10.0;net9.0`,
so the `net9.0` arm needs the .NET 9 **runtime** as well as the .NET 10 SDK — without it
that arm reports unavailable rather than failing, which is a thinner run that still looks
green.

## The harness is the point

`difftest/` is a differential correctness harness: it asks whether two independent debuggers
agree, and routes every disagreement to a recorded human judgement. Two rules follow, and
both are load-bearing:

- **A divergence is a triage item, not a bug.** Never bulk-accept a run under one note.
  Triage is per-class work: one cause, one note, one verdict.
- **`expected` is the only verdict that blesses a divergence as correct.** `gap` means one
  arm is genuinely worse and is deliberately not blessed; `flaky` is a recorded race.
  Prefer fingerprinted entries to path rules — an entry re-opens when the value changes,
  a rule cannot, and a rule that matches too much blinds the harness silently.

Run it, and its own negative controls, with:

```
cd hexdbg && cargo build --release     # NOT just `cargo build` -- see below
cd ../difftest
python -m difftest.run scenarios/*.json scenarios/ported/*.json
python tests/test_diffing.py
```

**Build `--release` first, every time.** The hexdbg arm prefers `target/release/hexdbg.exe`
over `target/debug/`, so a plain `cargo build` leaves an older release binary in place and
the whole suite diffs code that is no longer there. That is the one failure mode this
harness cannot catch by itself, because it comes back **green**. The adapter warns when the
binary is older than the sources; do not rely on reading the warning.

## The editor is a client too

`difftest` proves two debuggers agree; it does not prove VS Code can drive ours, because
its DAP client is not VS Code's. **After any change to the DAP surface** (`crates/hexdbg`,
a new request or capability, a change to launch, stop, step or exception handling) run the
real client as well:

```
cd vscode-smoke && npm install && npm test     # after cargo build --release
```

It opens a portable VS Code for about a minute and never the installed one; the verdict is
the exit code and `out/report.json`. `vscode-smoke/README.md` says what it covers and what
it does not.

## Oracles are evidence, not dependencies

netcoredbg and sharpdbg are diffed against, not shipped with, and both are pinned to an
exact version so a judgement is attributable to a build. **Do not patch a local oracle to
fix its bugs** — an oracle we have fixed is no longer independent evidence, and every local
fix is a place the arms agree because we made them agree. Report bugs upstream and bump the
pin. Both are MIT; preserve attribution for anything copied. **vsdbg is not** — read its
EULA before using it as an oracle, and do not decompile it under any reading.
