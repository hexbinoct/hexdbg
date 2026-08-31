# Ported corpus programs — provenance and attribution

Everything under this directory is **derived from the netcoredbg test-suite** and is
redistributed under its licence.

```
Copyright (c) 2017 Samsung Electronics Co., LTD
Distributed under the MIT License.
```

The full licence text is in `refs/netcoredbg/LICENSE` (fetched, not committed —
`git clone --depth 1 https://github.com/Samsung/netcoredbg.git refs/netcoredbg`).
netcoredbg's authors are listed in `refs/netcoredbg/AUTHORS`.

ROADMAP §6 requires attribution to be preserved for anything copied from an MIT oracle.
Each generated `Program.cs` carries the notice in its own header as well, because a file
that travels out of this directory has to carry its provenance with it.

## What was changed

`../../tools/port_netcoredbg.py` generates these from
`refs/netcoredbg/test-suite/VSCodeTest*/Program.cs`. **Do not edit them by hand** — re-run
the tool.

A netcoredbg test is a single file holding both the debuggee and the test script: the
program is annotated with `Label.Breakpoint("BREAK1")`, and the assertions live in
`Label.Checkpoint(...)` lambdas inlined into the same method. The port:

1. keeps Samsung's debuggee code, verbatim apart from the removals below;
2. strips the `Label.Checkpoint(...)` lambdas and the `NetcoreDbgTest` harness;
3. rewrites each `Label.Breakpoint("X")` as difftest's `// BREAK: X` marker — the same
   idea arrived at independently, which is the reason this port is mechanical at all;
4. harvests the *expressions* from `GetAndCheckValue` / `CheckErrorAtRequest` into the
   scenario's `evaluate` list.

`Nullable` and `ImplicitUsings` are switched back off per project: this code was written
for `netcoreapp3.1` and turning them off is preferable to editing Samsung's source to
satisfy a newer language default.

## What was deliberately not ported

**The expected values.** netcoredbg's expectations are netcoredbg's own answers, and
adopting them as golden would bake this project's oracle bugs into its test suite — the
harness has already recorded `{int[5]}` for an array as a divergence, and that exact
string is an expectation in the source suite. difftest asks whether the arms agree and
lets a recorded adjudication say which is right.

Asserting an *independently* correct value is a real and different kind of test — it is
the only thing that catches both debuggers being wrong the same way, which differential
testing structurally cannot. It is noted as an open item in `../../README.md`.
