# Outermost escalation -- two variants, built, measured, not merged (2026-11-02)

**Variant B was taken on 2026-12-10** (the user's decision) and is in the engine:
`DebuggeeMemory::escalate` holds an eligible frame and takes the outermost one, for every
escalation. `outermost-escalation-all.patch` is applied -- **do not apply either patch
again** -- and `outermost-escalation.patch` (variant A) is superseded. What the whole suite,
`cargo test`, vscode-smoke and the benchmarks said with it in is in `hexdbg/EVALUATOR.md`
(section 8, question 10, "Taken 2026-12-10: outermost escalation") and at the top of
`NEXT.md`; this file is kept as the measurement the decision was made on, and everything
below is as written on 2026-11-02, before the decision.

NEXT.md's item 1, the open (ii-b) question, is **the user's call**, so this is parked, not
landed. Today escalation makes the *innermost* eligible frame whole in the program, one replay
round each. For `countdown.Last()` (`difftest/corpus/Extensions`) that makes each
`Ticker.MoveNext` separately; the replay then reads `Current` from the advanced ticker, a stale
read, refused. The question recorded as open: when a writing frame is first escalated, make the
*outermost* eligible frame instead -- `Enumerable.Last(countdown)` as one real call, the way a
debugger that makes calls (Visual Studio, netcoredbg, sharpdbg) answers.

A second finding, from the coordinator the same day, bears on the same rule:
`_appHost.HttpPort` at `difftest/tools/bench_web.py`'s stop **leaks a reference count in the
program**. Round 1 makes `ReferenceCountedProviderManager.GetReference` (escalated in place of
`Monitor.TryEnter_FastPath`, a non-writing wall); round 2 meets another wall and makes
`AppHost.get_HttpPort` whole, which encloses the round-1 call. The real getter does its own
`GetReference`/`Dispose`, but round 1's +1 is never undone (its interpreted `using` never
reaches `Dispose`). So two variants are parked here:

| | patch | rule |
|---|---|---|
| **A** | `outermost-escalation.patch` | outermost eligible frame only when the refusal is a store into the program (`wrote`); every other escalation unchanged (innermost) |
| **B** | `outermost-escalation-all.patch` | outermost eligible frame for **every** escalation |

Both are against `c5add4c` and independent (apply one, not both).

## The design (both variants)

`DebuggeeMemory::escalate` (`eval/memory.rs`) is offered each interpreted frame as a refusal
travels out, innermost first; the last call has `outermost` set (the frame the interpretation
started in). Today the first eligible frame is recorded and the memory settles. The prototype
adds one field, `held`: when the rule prefers the outermost frame and the frame offered is not
the last, an eligible frame is not recorded but **held** (its `Call`, built exactly as today,
with its escalation mark), and the next frame out is asked. A further-out eligible frame
replaces the held one (the old `Call` released); at the last frame offered, if that frame is
itself eligible it is taken as today, and if not, the held frame is taken. Eligibility is
unchanged -- `plan_escalation` (program values only: no lambda the expression wrote, no object
or string the interpreter built, no managed pointer, so no `out`/byref the evaluation holds, no
struct return, no `Monitor`/`Lock`), `stale_bars`, the settle rules, the one-call-a-round rule,
the type-initializer wait, the step-5 prerequisites (a frame that needs a string or a box made
first is still deferred, and a held frame that needs none wins over it, as a nearer frame
needing none did before), `never`/`onRequest`/`always` and `funcEvalCallBudget`. Under
`onRequest` a watch's offer names the held-or-outer frame the same way (a listing's later rows
too). Nothing in the replay or the memo (`funceval.rs`) changes: a frame made whole is
remembered at its mark and answered at entry, as before.

## Measured (linux-x64, .NET 10.0.13; `c5add4c` + the prototype)

The measurements used one build with the rule chosen at run time (an env switch,
`HEXDBG_OUTERMOST=writing|all`, unset = today), so all three ran on the same binary; the parked
patches hardwire it (the only difference: `prefers_outermost`'s body). "off" is today's rule.

### 1. `countdown` on a fresh stop (each expression its own debuggee), `repl`

Calls are the `FuncEval start:` lines of `HEXDBG_TRACE`; ms is the whole request, `onRequest` /
`always`. The program's own answers (source: a countdown from 3): `Last` 1, `Max` 3, `Sum` 6,
`First` 3.

| | off (today) | A (writing) | B (all) |
|---|---|---|---|
| `countdown.Last()` | refused, stale read; 2 calls (`MoveNext` x2); 12.0 / 17.7 ms | **1**; 1 call (`Enumerable.Last`); 9.8 / 10.9 | **1**; 1 call; 9.6 / 9.3 |
| ... evaluated again | refused again (2 more `MoveNext`s made) | `threw System.InvalidOperationException` (the ticker is spent, as after one real call) | same as A |
| `countdown.Max()` | refused, stale; 6 calls (`GetMethodTable`, `GetRuntimeType` x2 each, `MoveNext` x2); 23.7 / 23.5 | **3**; 5 calls (the four type calls, then `Enumerable.Max` whole); 25.2 / 26.4 | **3**; 2 calls (`GetMethodTable`, `Enumerable.Max`); 17.1 / 17.2 |
| `countdown.Sum()` | refused, stale; 6 calls; 30.8 / 23.2 | **6**; 5 calls; 20.2 / 19.9 | **6**; 2 calls; 11.8 / 11.5 |
| `countdown.First()` | 3; 3 calls (`Enumerable`'s cctor, `GC.SuppressFinalize`, `MoveNext`); 14.7 / 14.1 | 3; 3 calls (`Enumerable.First` in place of `MoveNext`); 13.9 / 13.9 | 3; same as A; 13.7 / 14.0 |
| watch, `onRequest` | offers `Ticker.MoveNext` (writes `_left`) | offers `System.Linq.Enumerable.Last` "(which writes to the program: a store to 'Extensions.Ticker._left')" | same as A |
| watch, `always` | refused, stale; 2 calls | 1; 1 call | 1; 1 call |

`onRequest` and `always` gave identical answers and call lists in every row.

### 2. `rounds` (one stop, in order; identical under `onRequest` and `always`)

`Enumerations` counts the program's enumerations; one real call per aggregate adds 1.

| | off | A | B |
|---|---|---|---|
| `rounds.Last()` | 1; 4 calls (`GetEnumerator`, `MoveNext` x2, `Enumerable.Last` whole) | 1; **1 call** | 1; 1 call |
| `Enumerations` after | 2 | **1** | **1** |
| `rounds.Max()` | 3; 8 calls | 3; 5 calls | 3; 2 calls |
| `Enumerations` after | 4 | 2 | 2 |
| `rounds.Sum()` | 6; 8 calls | 6; 5 calls | 6; 2 calls |
| `Enumerations` after | 6 | 3 | 3 |
| `rounds.Where(x => x > 1).Count()` | refused, stale; 6 calls | the same | the same |
| `Enumerations` after | 7 | 4 | 4 |
| watch `rounds.Last()`, `onRequest` | offers `Rounds.GetEnumerator`; `Enumerations` stays 0 | offers `Enumerable.Last` (store to `_enumerations` named); stays 0 | same as A |

What changed: every answer is the same; the program is now left as one real call leaves it (one
enumeration per aggregate, where (ii-b) left two -- an abandoned enumerator two `MoveNext`s in,
then the whole frame). Unchanged in all three: the refused `Where(..)` still costs the program an
enumeration (`GetEnumerator` and two `MoveNext`s are made before the stale read refuses) -- a
refused evaluation with a side effect, which neither variant addresses (the lambda keeps every
frame out to `Count` ineligible).

### 3. `cargo test --release -j2`

Runs on the switch build (620 tests + a temporary probe, 621):

- **A:** 619 pass, 2 fail -- `extension_calls::a_replay_does_not_read_what_a_later_call_left_behind`
  (expected the stale refusal for `countdown.Last/Max/Sum`; now 1/3/6) and
  `on_a_stale_read_the_frame_that_took_the_collection_is_made_whole` (expected `Enumerations`
  2 then 4 and the `GetEnumerator` offer; now 1 then 2 and the `Enumerable.Last` offer). In both
  the **new value is the program's**: `Last`/`Max`/`Sum` of a countdown from 3, and one
  enumeration per call the program would make. The old expectations recorded the refusal and
  the (ii-b) cost, not program values.
- **B:** 618 pass, 3 fail -- the same two, and
  `funceval_escalation::on_request_offers_the_escalated_call_by_name`: the offer for
  `FuncEval.Escalation.Outer(holder)` now names `Outer` where the test asserted `Locked`
  ("nearest, not outermost" -- a design statement, not a program value; both expand to 40,
  `Outer`'s `Locked(holder) * 10`).

The patches update those tests and add one, `a_writing_frame_makes_the_outermost_eligible_frame_whole`
(`countdown.Last()` 1, then the second evaluation throws `InvalidOperationException`), which
**fails with the change off** (measured: the stale read's refusal, and the two adjusted tests
fail too). Hardwired, with the updated tests: `extension_calls` 4/4 and `funceval_escalation`
7/7 for each. Whole suite hardwired: **B 620 of 621**, the one failure
`funceval_copies::a_copys_rows_follow_the_mode` timing out waiting for a *launch's first stop*
(before that launch evaluates anything; 72 s); it passed 3 of 3 run alone right after and
passed in the switch-build run -- read as a load flake, not proven. **A 621 of 621.**

### 4. difftest: `linq enumerators collections members generics graphs nc-evaluate`

Nothing adjudicated or accepted. Captures were also dumped for off/A/B and the hexdbg arms
diffed leaf by leaf, ignoring volatile leaves (`_stackTrace` bytes, `m_handle`, `_methodPtr`).

- **off:** all seven green.
- **A:** all seven green, **nothing re-opened**. Captures: 2 rows changed, both in `graphs`
  under `always`: `$exception._exceptionMethod`'s `ReturnParameter (System.Reflection.MethodInfo)`
  and `ReturnType (System.Reflection.MethodInfo)` went from `<not evaluated: this needs a call
  to 'System.Runtime.InteropServices.GCHandle.InternalGet' ...>` to `{Void}` / `{System.Void}`
  (they sit at the end of a listing that spends the 64-call budget; fewer calls earlier leave
  budget for them -- probable, not confirmed by a second baseline run). Correct values, in the
  recorded ToString-rendering class.
- **B:** `graphs` and `nc-evaluate` untriaged, **49 rows re-opened**, no wrong answer among them:
  - **44 `onRequest` offers renamed** (34 `graphs`, 10 `nc-evaluate`) -- a refusal changing
    shape. The offer now names the outermost eligible call, which is the getter the row is for,
    where it named an internal call nearest the wall:

    | rows | old offer names | new offer names |
    |---|---|---|
    | `$exception.TargetSite`, `.Source` | `Exception.GetExceptionMethodFromStackTrace` | `Exception.get_TargetSite`, `get_Source` |
    | `$exception.StackTrace`, `.SerializationStackTraceString`, `error.StackTrace`, `error.SerializationStackTraceString` | `System.Diagnostics.StackTrace..ctor` | `Exception.get_StackTrace`, `get_SerializationStackTraceString` |
    | `error._exceptionMethod.*`, `error.TargetSite.*` (`GenericParameterCount`, `MetadataToken`, `ReturnParameter`, `ReturnTypeCustomAttributes`, `IsCollectible`, `IsGenericMethod`, `IsGenericMethodDefinition`, `DeclaringType`, `ReflectedType`, `ReturnType`, and the `(MethodInfo)` twins; 28 rows) | `RuntimeMethodHandle.GetGenericParameterCount` / `GetMethodDef` / `HasMethodInstantiation` / `IsGenericMethodDefinition`, `RuntimeType.get_Cache` / `get_IsCollectible` | `RuntimeMethodInfo.get_<the property>`, `RuntimeType.ToString` |
    | `lambda1.Method`, `lambda2.Method` at five stops (10 rows, `nc-evaluate`) | `Delegate.FindMethodHandle` | `Delegate.get_Method` |

    netcoredbg answers each row; hexdbg offered under `onRequest` before and still does. Read:
    the new names are easier to act on (the user expands the property they see), and they are
    the call the expansion makes.
  - **5 `always` rows newly answered** (`graphs`, `$exception.TargetSite`'s
    `ReturnTypeCustomAttributes`, `ReturnParameter`, and the three `(MethodInfo)` twins):
    `{Void}` / `{System.Void}` against netcoredbg's `{System.Reflection.RuntimeParameterInfo}` /
    `{System.RuntimeType}` -- correct, the recorded ToString-rendering class (sharpdbg's
    style), previously budget-exhausted offers. Read: correct.
  - Not re-opened but changed (agreeing with netcoredbg now, or under a rule): 11 more `always`
    rows in `graphs` answered where the budget ran out before -- `GenericParameterCount` 0,
    `IsCollectible`/`IsGenericMethod`/`IsGenericMethodDefinition`/`ContainsGenericParameters`
    `false`, `MethodImplementationFlags` `IL` (netcoredbg's values), and on `$exception._exceptionMethod`
    the `ReturnParameter`/`ReturnType`/`ReturnTypeCustomAttributes (MethodInfo)` rows
    `{Void}`/`{System.Void}` (the rendering class, already fingerprinted at those paths).

**Calls made over the seven scenarios** (one traced run each, all five arms): off 743 calls,
377 of them frames made whole; A 731 / 367; **B 564 / 205** (-24% calls, -46% frames).

### 5. The leak (`bench_web.py`, the coordinator's repro, one rep, `repl`, `onRequest`)

`_refCount` before, then `HttpPort`, `HttpPort + 0`, `HttpPort + 1`, then `_refCount + 0`:

| | refCount before -> after | calls per `HttpPort` |
|---|---|---|
| off | 1 -> **4** | 2 (`GetReference`, then `AppHost.get_HttpPort` whole) |
| A | 1 -> **4** (the walls are a lock and a string address, not a store: A does not apply) | 2 |
| B | 1 -> **1** | 1 (`AppHost.get_HttpPort`) |
| netcoredbg (coordinator's run) | 1 -> 1 | -- |

**Frames made whole that enclose calls this request had already made** (a measurement-only
trace line in `funceval::remember_frame`, not in either patch; the seven scenarios): off 81
frames enclosing 178 earlier calls, ~111 of them escalated frames (`SR.get_Word_At`,
`StackTrace.ShowInStackTrace`, `GC.AllocateUninitializedArray`, `RuntimeType.get_IsCollectible`,
`RuntimeAssembly.Get*`, `Delegate.FindMethodHandle` ...); A 75 / 166 / ~102; **B 75 / 115, of
which ~10 escalated frames**, the other 105 leaf calls (`TypeHandle.GetCorElementType` 40,
`RuntimeHelpers.GetMethodTable` 34, `RuntimeTypeHandle.ContainsGenericVariables` 8,
`GetModuleIfExists` 7, `IsReferenceOrContainsReferences` 5, `Lzcnt` 8,
`Exception.IsImmutableAgileException` 2, `IsBitwiseEquatable` 1) -- all read-only FCalls and
intrinsics. The ~10 frames are one request: a listing of `TargetSite` whose
`ReturnParameter` row's `ParameterInfo.ToString` is made at a mark below 11 calls the
*other* rows of the same listing had made (`get_InvocationFlags`, `get_MetadataToken`,
`RuntimeType.ToString` ...). That looks like the memo's mark rule in a listing (the calls
after a frame's mark are taken to be inside it), present before this change, and makes those
rows' calls again in the next round -- not investigated further.

The other option the coordinator named -- *detect a frame that encloses calls already made and
refuse it by name* -- was reasoned about, not built: the detection can only happen in the round
after the enclosed call was made, so the call's effect (the +1) is already in the program; a
refusal there would keep the leak and lose the answer. Only choosing the outer frame *before*
making the inner one avoids it, which is B.

### 6. Timing (`bench_web.py`, 7 reps, `repl`, median (min) ms; same binary, rule by switch)

| | off | A | B |
|---|---:|---:|---:|
| `_appHost.HttpPort` | 9.63 (9.03) | 9.09 (8.45) | **4.21** (3.90) |
| `Environment.MachineName` | 5.58 (5.35) | 7.04 (6.23) | **3.16** (2.89) |
| `Request.Headers.Any()` | 15.92 (15.63) | 15.98 (15.09) | 17.53 (16.06) |
| `Request.Headers.First().Key` | 17.70 (16.91) | 19.09 (17.68) | 19.34 (18.96) |
| `HttpContext.Request.Headers.Count` | 13.34 (12.19) | 15.05 (12.74) | 13.92 (12.94) |
| `Request.Headers.Last().Key` | 23.79, refused | 23.38, refused | 25.65, refused |
| `Request.Headers.Select(h => h.Value.Count).Last()` | 55.36, refused | 54.17, refused | 57.62, refused |

Same answers in every column. `MachineName`: off makes `Interop.Sys.GetHostName` and then
`String.IndexOf` whole (2 calls); B makes `Environment.get_MachineName` (1). The countdown rows
are in section 1 (B is the fastest there too: `Sum()` 30.8 refused -> 11.8 answered). The rest
is within this box's noise (~±1.5 ms between runs).

**`Request.Headers.Last().Key` is refused under all three rules**, and not only for the stale
read: `Enumerable.Last<KeyValuePair<string, StringValues>>` returns a struct, so
`plan_escalation` passes over it ("returns a struct, which a func-eval's answer cannot be held
as"), and `TryGetLast`/`TryGetLastNonIterator` take `out bool found`. The frames escalation can
make stop at Kestrel's `EnumeratorBox.MoveNext` and the headers' `GetEnumerator`. So the
Jellyfin target of (ii-b), `Headers.Last().Key` == `"User-Agent"` (NEXT.md item 2), will not
answer on any of the three; answering it needs a struct return held across the call (e.g.
boxing the result in the program), which is separate work.

## What is risky

- **Both change what runs in the program, by design.** An aggregate made whole runs all of its
  body in the program, including code the interpreter would have run read-only. That is what
  netcoredbg, sharpdbg and Visual Studio do for a call, and what the user's (ii-b) already does
  on a stale read; but hexdbg's principle so far has been "interpret as much as possible, make
  the least call". B gives that up for every escalation: e.g. a user method that does visible
  work and, somewhere inside, takes a lock now runs whole (it would have been interpreted up to
  the lock, with only the locking call made).
- **The program is consumed as one real call consumes it.** `countdown.Last()` answered 1 and
  the second evaluation throws (the ticker is spent), as in Visual Studio; under (ii-b)/today a
  refusal also advanced it. A watch re-evaluated on every stop under `always` consumes again.
- **`onRequest` offers name a different call** (both variants for writing frames; B for all):
  the outermost eligible call, named with the store found deeper inside it
  (`'System.Linq.Enumerable.Last' (which writes to the program: a store to 'Extensions.Ticker._left')`).
  The store is real (the call makes it) but is not `Last`'s own field.
- **Not covered, B:** a leaf call (a placeholder or a no-IL method, made at the leaf without
  escalation) made in one round and enclosed by a frame escalated in a later round is still
  repeated or orphaned. In the seven scenarios every such call was a read-only FCall; one with
  an effect (a GC handle allocated, say) would leak as `GetReference` did. And the listing
  case above (sibling rows' calls dropped below a frame's mark) is untouched.
- **Not covered, A:** the leak, and any non-writing inner call later enclosed (off's ~111
  escalated frames enclosed in the seven scenarios, A's ~102).
- **No wrong answer was measured anywhere** (corpus probes, the full `cargo test`, seven
  scenarios, bench_web), and no debuggee was lost. The whole difftest suite (46 scenarios),
  vscode-smoke and the Mac/Windows were **not run** with either.

## Recommendation (for the user)

**B, if outermost is wanted at all.** The reason the open question gives for A -- an inner call
made in one round and then read past or enclosed in a later one gives the wrong state -- is not
specific to writing frames; the leak is the same mechanism through a lock wall, and A leaves it.
B answers `countdown` exactly as A does, fixes the leak, makes 24% fewer calls (46% fewer whole
frames) over the seven scenarios, is faster where it differs (`HttpPort` 9.6 -> 4.2 ms,
`MachineName` 5.6 -> 3.2, `countdown.Sum()` refused -> 11.8), and answers more `always` rows
within the call budget. Its cost is the principle (more of the program's code runs, as in every
debugger that makes calls) and 49 re-opened rows to triage (44 offers renamed to the getter the
row shows, 5 correct renderings). A is the conservative choice: nothing re-opened, `countdown`
answered, the leak left for another fix. Leaving both out keeps `countdown.Last/Max/Sum`
refused and the leak in place.

## Taking one

```
git apply wip/outermost-escalation-2026-11-02/outermost-escalation-all.patch   # B, or
git apply wip/outermost-escalation-2026-11-02/outermost-escalation.patch       # A
cd hexdbg && cargo build --release && cargo test --release
```

then the whole suite (B: triage the 49 rows, one class per cause), vscode-smoke (the offer text
changes), EVALUATOR.md section 8's escalation text ("innermost first", "nearest-first") and the
Jellyfin entry's (ii-b) paragraph rewritten, and the Mac's run.
