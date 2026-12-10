# Upstream issue drafts, 2026-12-10 (sharpdbg at `c726bb2`)

**Drafts only: nothing here has been filed, posted or sent** (the user's decision of
2026-10-31: drafted, not filed -- the user files them). One entry per cause, shorter than the
earlier files' entries: each names the scenario, the request and both answers, and **the
adjudication note it was judged under holds the full evidence** (the store and a phrase to
search for are given). **No standalone repro was written or run for any of them** -- every
"Actual" below is what the scenario's capture holds (`captures-linux-x64`, 2026-12-10), and
every "cause" was read from sharpdbg's source at the pin, not traced in a run. Before filing:
cut the repro down from the corpus program named, run it on the then-current sharpdbg, and
search its tracker (**not searched for these**).

**Environment for all of them.** sharpdbg `c726bb2345d2314dcea43ad48eb20a4826138faa`
(upstream's 2026-12-07 commit, built from source with .NET SDK 11.0.101 by
`tools/get_sharpdbg.py`); the debuggee on .NET 10.0.13, linux-x64; driven through difftest's
DAP client. "netcoredbg" is 3.2.0-1092.

What the re-pin fixed is not here: it is in `README.md`, "sharpdbg `c726bb2`: 142 commits, and
what they moved". sharpdbg#51, #53, #55 and #56's symptoms are gone or changed at this pin;
(m) below is what #56 turned into.

---

## Wrong values and lost values

### (j) A `sbyte` or `short` passed to a user-defined conversion in a `setVariable` is zero-extended: the program is written with 254 for -2, and the response says success

`nc-variables` (`VSCodeTestVariables`), `setVariable` on `Locals`: `varClass = testSByte` and
`varClass = testShort`, where `varClass` is a `TestImplicitCast1` with `op_Implicit(int)`,
`testSByte` is -2 and `testShort` is -3. C# accepts both (the operand widens to `int`, then the
operator) and stores -2 and -3.

- **Actual:** `success: true`, value `254` and `65533` (the type's `ToString()` of what it
  stored), and the read-back is the same. The operand's bits, zero-extended.
- **Not affected:** the unsigned neighbours (`testByte` 1, `testUShort` 4), and the same
  `sbyte` where no call is involved (`varNullableDouble = testSByte` stores -2).
- **Cause, read from source:** `CilInterpreter.cs`, `MaterializeForCallAsync` passes no
  parameter type to `MaterializeAsync`, so a call argument is materialised at the stack value's
  own width and a one-byte value reaches the `int` parameter.
- **Others:** netcoredbg refuses the set (empty message). hexdbg stores -2 and -3.
- **Note:** `nc-variables`, "both arms are wrong, in different ways". The worst of this file:
  a client is told the write succeeded.

### (k) `variables` on a struct's reference is stale after a `setVariable` on one of its members

`nc-variables`: `setVariable` on the struct local `setVarStruct`, `field_i = 4001` and
`prop_i = 4002`. The response says the new value; a `variables` request on the same reference
then still lists `2001` and `2002`. The set did reach the local (at the next breakpoint
`setVarStruct.field_i` evaluates to 4001).

- **Cause:** not traced. Upstream's own test (`SetVariableTests`) reads a struct member back
  through `evaluate`, never through the reference.
- **Others:** netcoredbg is stale for the field and fresh for the property; hexdbg is fresh.
- **Note:** `nc-variables`, "against its own word" (a self-check entry).

### (l) `[DebuggerBrowsable(RootHidden)]` on a member with no children drops the member: a scalar's value is reachable nowhere

`members` (`corpus/Members`): `LiftedNothing` has `RootHidden` on `Scalar` (an `int`, 6) and on
`Nothing` (a null reference), then a plain `Tail = 7`.

- **Actual:** the expansion lists `Tail` alone. A type with no proxy has no `Raw View`, so 6 is
  not in the tree at all.
- **Cause:** `ManagedDebugger_VariableInfo.cs`, `TryAddRootHiddenChildren` (upstream 3b768db,
  2026-11-07, "Fix RootHidden"): "a member's children in place of the member", and nothing for
  a value that has none.
- **Others:** netcoredbg ignores `RootHidden` on a field and lists all three. hexdbg honours
  the attribute and shows a member with nothing to lift as itself. For the null neither answer
  is obviously right; for the scalar a value is lost.
- **Note:** `members`, "RootHidden with nothing to lift".

### (m) A `[DebuggerTypeProxy]` whose constructor throws fails the whole `variables` request (a regression of 2026-12-07)

`members`: `Angry`'s proxy constructor throws `InvalidOperationException("proxy refused")`.
`nodeviews`: `ArraySegment<int>`, whose CoreLib proxy `ICollectionDebugView<T>` throws
`ArgumentNullException` when sharpdbg constructs it for the struct (the default segment and a
real one alike; why it hands the constructor a null is not traced).

- **Actual:** the `variables` request itself answers an error ("Failed to get variables:
  Evaluation threw System.InvalidOperationException"). No `Raw View` comes back, so the real
  members (`X = 30`; the segment's array, offset, count and elements) are unreachable.
- **Cause:** upstream d10a99b (2026-12-07, "default throwOnException to true in eval helpers")
  made `NewParameterizedObjectAsync` throw instead of returning the exception object, and the
  caller of `CreateDebuggerProxyInstance` does not catch it. Before it (sharpdbg#56) the
  exception's own members were listed as the value's children, with `Raw View` after them.
- **Expected:** fall back to the raw members, or at least keep `Raw View`.
- **Others:** netcoredbg ignores the proxy and lists the raw members. hexdbg lists the raw
  members (`X = 30`) and a `Proxy View` row that says the constructor threw (under `onRequest`,
  an offer to run it).
- **Note:** `members` / `nodeviews`, "whose constructor throws fails the whole expansion".

### (n) `PriorityQueue<K,V>`: the proxy's getter throws, and the exception's members are listed as the queue's own children

`nodeviews`: a `PriorityQueue<string, int>` holding four pairs. Its proxy
`PriorityQueueDebugView` has one member, `Items`.

- **Actual:** the queue's children are `_message`, `_stackTrace`, `TargetSite` and the rest of
  a `NullReferenceException` (thrown in `List<T>..ctor(IEnumerable<T>)` from `get_Items`), then
  `Static members` and `Raw View`. Nothing says the view failed.
- **Cause:** two things. Why the getter throws under sharpdbg is not traced (hexdbg's `always`
  arm builds the same proxy in the same program and reads the four pairs). The splice is
  `TryAddRootHiddenChildren`: a listed getter is called with `throwOnException: false`, the
  exception object comes back as the value, and since 3b768db a `RootHidden` member's object
  value is replaced by its members.
- **Note:** `nodeviews`, "whose proxy getter throws under sharpdbg".

## Breakpoints

### (o) A line breakpoint binds to the sequence point that starts latest on the line: verified, and never hit

`nc-srcbreakpointresolve` (`VSCodeTestSrcBreakpointResolve/Program.cs`, Samsung's test).

- Line 93, `void nested_func4() { }; void nested_func5() { };`: binds in `nested_func5`, which
  the program never calls. `verified: true`, never hit; netcoredbg and hexdbg stop in
  `nested_func4`. The same on lines 97 and 101. (The capture keeps no column for a breakpoint
  answer, so this is by elimination: a verified breakpoint on that line that is never hit can
  only be in the function nobody calls.)
- Line 111, a statement followed by `void nested_func14() {`: binds in the local function's
  opening brace (column 73), not on the statement (column 13). Line 113, `};`: on `Main`'s
  empty statement, not the function's closing brace. The three stop in the order 113, 112, 111
  against the other two arms' 111, 112, 113.
- Lines 120 and 124, `numbers.ForEach((string number) => {` and the `delegate` spelling: binds
  in the lambda's opening brace and stops once per element, not on the call, once.
- **Cause:** `ModuleMetadataReader_ResolveBreakpoint.cs`: of the methods with code on the line
  it takes the one whose sequence point starts latest, column included. Its containment check
  for a lambda passed as an argument (taken from netcoredbg and cited there) is reached only
  when two methods' points start at the same line and column, which a lambda and the call it
  is passed to never do.
- **Note:** `nc-srcbreakpointresolve`, "At the old pin 293d77f this chain never started".
  The same note carries (p) and (q).

### (p) A breakpoint on a line with no code inside a delegate moves up and out of it

Same program, line 125 (a comment line inside the delegate passed to `ForEach`). netcoredbg and
hexdbg answer line 126, the delegate's next statement, and stop there once per element.
sharpdbg answers line 124 and stops once in `Main` on the call: the call's sequence point spans
124 to 127, and a covering point is preferred to the next point below.

### (q) A field initialiser's breakpoint is bound in one constructor only

Same program, line 24 (a field initialiser of a class with two constructors). sharpdbg does not
stop when `new test_constructors(5)` runs it; netcoredbg binds it in both and stops.

### (r) A `hitCondition` it cannot read never fires, and nothing says so

`gates` (`corpus/Views`): a breakpoint with `hitCondition: "every other"`. It parses to
`HitCondition.Invalid`, which matches no hit (`Breakpoints/HitCondition.cs`): the breakpoint
answers verified and never stops. hexdbg stops and says why in the breakpoint's message;
netcoredbg ignores hit conditions altogether. (The other two defects the old entry recorded --
hits counted before the condition, no logpoints -- are fixed by 8e64005 and 8273b38.)

### (s) A breakpoint in a `[DebuggerStepThrough]` / `[DebuggerNonUserCode]` / `[DebuggerHidden]` method binds and stops under just-my-code

`nc-breakpoint`: five breakpoints on the opening braces of such methods (lines 62, 67, 72, 80,
88), set with just-my-code on. netcoredbg and hexdbg answer `verified: false` and do not stop.
sharpdbg answers verified and stops at all five: it marks a whole module just-my-code
(`ManagedDebugger_EventHandlers.cs`, `corModule.SetJMCStatus(true, 0, [])`) and reads the three
attributes only when a step completes. **The stepping half of this is already reported, sharpdbg#52** (`stepIn` entering
attributed methods; open, and unchanged at this pin: `nc-stepping` from step 10,
`nc-nojmcasyncstepping` from step 1). The binding half is new and may belong on the same issue.

## Stepping

### (t) A `stepOut` from `async Main` with nothing awaiting it stops in the compiler's `<Main>`, line 0, instead of running to exit

`nc-asyncstepping` step 44 and `nc-nojmcasyncstepping` step 13: a `stepOut` from `async Main`'s
last statement, reached on a pool thread after `await Task.Delay(5000)`.

- **Expected** (Samsung's test, netcoredbg, hexdbg): the program runs to its end.
- **Actual:** a `stopped`, reason `step`, one frame,
  `...Program.<Main>(string[] args)`, line 0, column 0, no source.
- **Cause:** upstream ac901e5 (2026-11-14, "align where async step outs land").
  `TryCreateStepOutToAwaitingUserFrame` steps out to the first frame of a user module with
  symbols -- a per-module test, and the synthesised entry point is in the user module -- and
  `HandleStepComplete` (`StepOutToAwaitingUserFrame -> ReportStopAtActiveFrame`) reports the
  stop without asking whether the frame has a source line, where every other completion in
  that method steps on when there is none.
- **Note:** `nc-asyncstepping`, "Step 44, the chain's last".

### (u) A `stepIn` from the closing brace of a `using` block steps over the program's `Dispose()`

`nc-stepping` (`VSCodeTestStepping`), `test_step_comp_M_5`, line 110: the `}` of
`using (var c = new TestStepWithCompilerGenCode()) { ... }`.

- **Expected** (the upstream test, netcoredbg, hexdbg): the step enters `Dispose()` (lines 101
  to 103).
- **Actual:** it lands on the next statement, line 111. The same at line 120 (`using var c2`).
- **Cause:** upstream 8236f13 (2026-09-14, "fix async stepping"): a step that completes on a
  hidden sequence point goes on with a step **over**, whatever the request was
  (`ManagedDebugger_EventHandlers.cs`, `HandleStepComplete`, "Skip hidden sequence points"),
  so a call the compiler placed in hidden code is passed over.
- **Note:** `nc-stepping`, "Consequence rows. This chain has compared a different point".

## Protocol and typing

### (v) A timed-out evaluation answers `success: true`

`nc-evaluate`: `TestTimeOut()`, a static method that sleeps ten seconds. Since upstream 722b0a8
(2026-11-07, "timeout for eval") sharpdbg aborts it after five seconds and answers
`success: true`, `result: "error: Evaluation timed out after 5 seconds"`,
`presentationHint.attributes: ["failedEvaluation"]`. A timeout is a refusal, not a value:
`success: false` with the text in `message` is what a client can act on (netcoredbg:
`success: false`, "Evaluation timed out."). This is sharpdbg's transport for every evaluation
failure, so it is one report with the thrown-exception rows
(`error: Evaluation threw System.NullReferenceException`, also `success: true`).

### (w) `evaluate` of an `nint` / `nuint` local is typed `long` / `ulong`

`shapes`: a watch on `wideNint`, `wideNuint`, `highBit`. The values are whole and right (a fix:
at the old pin the watch failed); the `type` is `long` / `ulong`, where sharpdbg's own `Locals`
row for the same variable says `nint` / `nuint`. Cause, from its source:
"ICorDebugEval.CreateValue rejects ELEMENT_TYPE_I/U, so native integers are created at their
fixed width" (`CilInterpreter.cs`, `GetCreatablePrimitiveElementType`; 789bc4e).

### (x) A null read through a trivial getter is typed by the backing field, not the property

`graphs` and both exception-breakpoint scenarios, 45 rows: `System.Exception` declares
`private object? SerializationWatsonBuckets => _watsonBuckets;` and `_watsonBuckets` is a
`byte[]`. Since upstream 24c35a2 (2026-11-27, "read trivial getter fields instead of func
evaling them"; `ManagedDebugger_TrivialGetters.cs`, `TryReadTrivialGetter`) the null is typed
`byte[]`; netcoredbg and hexdbg type it `object`, the property's declared type. Small, and
arguably a matter of taste for a null; listed because the row is the property's.

### (y) A frame in a module without symbols carries a source no client can open

`nc-nojmcasyncstepping`, just-my-code off: once a stop's active frame is in a module without
symbols, sharpdbg generates a PDB for `System.Private.CoreLib` by decompiling it, and from then
on every runtime frame carries a source, line and column
(`ExecutionContext.RunInternal` at `ExecutionContext.cs:168:4`). The `source.path` is the
generated PDB's document name, a relative path
(`decompiled/System.Private.CoreLib/<mvid>/System.Threading/ExecutionContext.cs`) that is not a
file on disk, sent with `sourceReference: 0`; the type to decompile travels in a non-standard
`decompiledSourceInfo` field. A standard client shows a location it cannot open. Suggested: a
non-zero `sourceReference` served by the `source` request. (The decompiled lines were not
checked against a decompilation.)

---

## Not for upstream: where sharpdbg at this pin is ahead of hexdbg

For hexdbg's own backlog; each is in the `nc-variables`, `generics` or
`nc-nojmcexceptionbreakpoint` store under the note named.

- **`varNullableDouble = testClass`** (`setVariable`; a `double?` from a `TestImplicitCast1`
  with `op_Implicit : int`). C# accepts it and stores 12; sharpdbg performs it. hexdbg refuses
  ("cannot convert 'VSCodeTestVariables.TestImplicitCast1' to 'double'"), as netcoredbg does.
  A user-defined conversion followed by a lift to `T?` is not tried.
- **A refused set carries the compiler's diagnostic.** sharpdbg compiles `target = value` with
  Roslyn and answers CS0266 / CS0029 / CS0031 / CS0664 / CS0200 text ("Cannot implicitly
  convert type 'sbyte' to 'char'. An explicit conversion exists (are you missing a cast?)").
  hexdbg's refusals are right but in its own, more generic words.
- **A tuple's value text.** sharpdbg renders `(10, "ten")`, each element as it renders any
  value, so a string is quoted. hexdbg renders `{(10, ten)}`: the runtime's
  `ValueTuple.ToString()`, bare strings, in braces (`generics`, the local `plain`).
- **`exceptionInfo.description`'s innermost line carries the message**
  (`Innermost exception \t System.Exception : Message1`); hexdbg names the type only.
