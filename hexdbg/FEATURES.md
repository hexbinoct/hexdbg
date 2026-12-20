# What hexdbg can do

A debugger for .NET programs (C#; F# and VB programs use the same runtime and PDB format but have
not been tested; measured on .NET 9 and 10), for VS
Code and the editors that install from Open VSX, and for any client that speaks the Debug Adapter
Protocol. This page is what a user can expect to work, and the limits, stated next to the feature
they limit. Settings: `CONFIGURATION.md`. How it compares with netcoredbg and sharpdbg, measured:
`COMPARISON.md`. Status as of 2026-10-25.

**Platforms.** Everything below was last built and tested on Linux x64, macOS arm64 and Linux
arm64 (2026-10-25; Linux arm64 in a container on the Mac). Windows x64 runs the same engine and
was last tested on 2026-10-04; everything added since is untested there -- marked by platform
where it depends on one, otherwise expected to work but not yet measured. No 32-bit, no .NET
Framework, no Mono.

## Getting it running

- **VS Code** (and VSCodium, Cursor, Windsurf, Kiro): the `vscode-extension/` folder builds a
  `.vsix` with the debugger inside (`npm run package`). F5 in a folder with one project builds it
  and debugs it, no launch.json needed; Ctrl+F5 runs it without the debugger. "Add
  Configuration" offers launch and attach, every setting described. Not yet published.
- **Any other DAP client** (nvim-dap, Helix, Emacs dap-mode, ...): `tools/package_release.py`
  makes an archive with `hexdbg` and the `dbgshim` it needs; the client runs
  `hexdbg --interpreter=vscode`.
- **Another machine or a container**: `pipeTransport` (ssh, `docker exec`), or `hexdbg --server`
  with an `ssh -L` port forward and the client's `debugServer`.

## Breakpoints

- Line breakpoints, verified before the program starts (from the PDB), on the statement's first
  line; inline (column) breakpoints -- a lambda's body on the same line as its call.
- Conditions (`i > 10`, `name == "x"`, calls allowed under `funcEval`'s rules), hit counts
  (`== 5`, `>= 5`, `% 3`, ...), logpoints with `{expressions}` (and `{x, h}` hex, `{s, nq}`).
  A condition costs about 1 ms a hit, most of it the runtime's own (measured; see COMPARISON.md).
- Function breakpoints (`Namespace.Type.Method`, with overloads by parameter list).
- Exception breakpoints: "All Exceptions" and "User-Unhandled", each with an optional list of
  exception types (`System.ArgumentException, !System.IO.IOException`). User-unhandled includes
  an exception escaping an `async void` method (netcoredbg and sharpdbg miss that one).
- Instruction breakpoints, in the disassembly view.
- Not: data breakpoints (the runtime offers them on Windows only; not built).

## Stepping and control

- Step over / into / out, through `async`/`await` (the step lands where the method resumes, on
  whatever thread), iterators and `await foreach`, local functions and lambdas. Just My Code on
  by default; property and operator calls stepped over by default.
- Step into a chosen call on the line ("Step Into Target"), set next statement ("Jump to
  Cursor"), restart the current method ("Restart Frame", top frame only), restart the whole
  program in the same session, pause, and instruction-level stepping in the disassembly.
- Return values after a step: `$returnValue` and a row per call the step returned from.
- A client that goes away without a `disconnect` ends the session as `disconnect` would: a
  launched program is terminated, an attached one detached and left running -- when the
  adapter's stdin closes or it gets `SIGTERM`, `SIGINT` or `SIGHUP`. A launched program also
  outlives no `SIGKILL` of the adapter: a watchdog process ends it (Linux and macOS; not on
  Windows, where only the stdin case is covered). The `process` event names the program's pid.

## Stacks, threads, modules

- Call stacks with `[Async]` frames: the methods awaiting the one you stopped in, even when it
  resumed on a pool thread. Thread names as the program set them.
- Modules (symbol status, optimized or not, path), loaded sources, and sources embedded in the
  PDB or fetched by SourceLink (off unless allowed, checked against the PDB's checksum), and PDBs
  fetched from symbol servers (off unless configured).
- A frame's machine registers, with `showRegisters: true` (off by default): a `Registers` scope
  (DAP's `registers` hint) in hex, addresses linked to their memory, the flags as bits, the vector
  registers full width; a caller's set lists only what an unwind restores, and says it is partial.
  Read-only.
- Disassembly of the JIT's code (x64 and arm64, a call's target named on both), and the bytes behind a value
  (read memory; write memory only inside a primitive value the stop has shown, and not at all
  with `enableWriteMemory: false`).

## Looking at values

- Locals, arguments, `this`, statics (a "Static members" node), `$exception`.
- `[DebuggerDisplay]`, `[DebuggerBrowsable]` and `[DebuggerTypeProxy]` (the proxy under the
  `funcEval` rules), `ToString()` overrides.
- The compiler's own fields are hidden, as netcoredbg hides them: an expanded iterator or async
  state machine shows its parameters and `Current`, not `<>1__state`, `<>4__this` or a hoisted
  `<i>5__1`; a closure's display class its own scope's captures, not `CS$<>8__locals1`.
  Auto-properties (and records' positional members) show as properties, anonymous types'
  members and fixed buffers as written. Inside such a method's own frame, `this`, hoisted
  locals and captured variables are still the frame's locals. `showCompilerGeneratedMembers:
  true` lists them again, under their raw names.
- Collection views without running program code: arrays, `List`, `Dictionary`, `HashSet`,
  `Queue`, `Stack`, `SortedList`, `LinkedList`, `SortedSet`, `SortedDictionary`, the concurrent
  and immutable collections, `ArraySegment`, `Keys`/`Values` -- paged, with a "Raw View".
- "Add to Watch" and "Copy as Expression" on a row: its `evaluateName`, an expression that reads
  the same value back -- `holder.Count`, `grid[1, 2]`, a static as `Ns.Type.Field`, a view's
  element by the route it was read (`list._items[2]`). A row with no C# spelling has none: `Raw
  View`, `Static members`, a `[DebuggerTypeProxy]`'s rows, a base member qualified by its type,
  an explicit interface implementation, a returned value.
- Hex display (the client's toggle, or `, h` in a watch); set a value (`setVariable`,
  `setExpression`), including through a property's setter under the `funcEval` rules; with
  `enableDebugConsoleAssignment: true`, also by typing `x = 5` in the Debug Console (the same
  write). A `SortedSet`/`HashSet` element is writable through its view unless
  `enableSetElementWrites: false`.
- A delegate's value is a link to the lambda or method it calls.

## Evaluating expressions (watch, hover, Debug Console, conditions)

hexdbg evaluates C# itself: it parses and binds the expression as C# does, and runs the
program's own property getters and methods in an interpreter over the program's memory, so most
answers need no code to run in the program at all. When something does need the program to run
(a native method, a lock, a type initializer), the `funcEval` setting decides: `never`;
`onRequest` (the default: the Debug Console runs it, a watch or hover shows "expand to run it");
`always`. How many calls one request makes (`funcEvalCallBudget`, 64), whether a struct copy
may be boxed for one (`funcEvalBoxStructCopies`) and whether a throw the interpreter ran alone
gets an exception object made in the program (`funcEvalMakeExceptions`) are settings too
(CONFIGURATION.md, "Preference settings"), each defaulting to the recorded answer.

What works: names, members, indexers, arithmetic and comparison with C#'s conversions and
`checked` rules, lifted operators over nullable values (`someInt > 3`, `noneInt + 1` is
`null`, `someInt ?? 0`, `(int)someInt`; an `int?` lambda parameter, `maybes.Where(m => m >
100)`, with its `HasValue`, `Value`, `GetValueOrDefault()` and every other member of
`Nullable<T>` -- `m.ToString()`, `m.Equals(4)`, `m.Value.CompareTo(5)`), casts to a nullable type
(`(long?)someInt`, `(int?)null`) and members after one or after a nullable operator
(`((int?)5).HasValue`, `(someInt + 1).Value`), a lambda that answers a nullable
(`maybes.Select(m => m + 1).Sum()`, `maybes.Max(m => m + 1)`), a nullable passed on to a method taking one
(`Nullable.Compare(someInt, noneInt)`, `maybes.Where(m => Nullable.Equals(m, 8))`) or boxed to
`object` or an interface as C# boxes it (its value, or `null`: `object.Equals(noneInt, null)`,
`(object)someInt`), a nullable result shown as its value or `null`, a null result shown at the
type it was declared with (`people.Find(p => p.Age > 100)` is a null `Linq.Person`),
casts between numeric types and to reference types (`(object)5`,
`((IEnumerable)numbers).GetEnumerator()`; a failed one is InvalidCastException or C#'s CS0030),
boxing a value where `object` or an interface is taken (`Id<object>(7)`), `System.Array`'s
members on an array (`numbers.Rank`, `GetLength(0)`, `GetValue(2)`), members of the interface a variable is
declared as (`iterator.Current` on an `IEnumerator`), string concatenation and interpolation, `?.`
`?[ ]` `??`, `?:`, user-defined operators and conversions, method calls with overload resolution
and generic inference, extension methods, lambdas, LINQ chains (`people.Where(p => p.Age >
30).Select(p => p.Name).First()`), `Sum`/`Max`/`Min`/`Average` over a chain
(`nums.Select(x => x * 2).Max()`, `people.Select(p => p.Age).Average()`; `int`, `long`,
`double`, `decimal`; `Object.GetType()` on the iterator answered in the interpreter, nothing run
in the program for it), LINQ's span fast path with a lambda (`nums.Any(n => n > 8)`,
`nums.Count(n => n > 3)`, `people.Any(p => p.Age > 40)`, `new int[] { 4, 6 }.Sum()`,
`nums.Where(n => n > 3).Count()`; `MemoryMarshal.GetArrayDataReference` and `Unsafe.Add`
answered in the interpreter, taken 2026-10-31; a string's first character, `p.Initial == 'C'`,
with no call even under `never`), any aggregate after an `OrderBy` (`nums.OrderBy(n =>
n).Max()`, `.ElementAt(2)`, `.Skip(1).First()`, `.ToList()[1]`, `ThenBy`, `OrderByDescending`;
`Unsafe.IsAddressLessThan` answered for two elements of one array, 2026-10-31), combined
operators (`nums.Where(n => n > 2).Where(n => n < 9).Sum()`, `Select(..).Select(..)`; a delegate
CoreLib's own code makes with `ldftn` is made and invoked in the interpreter, never in the
program), a `decimal` lambda parameter (`prices.Where(p => p > 2).Sum()`,
`prices.Select(p => p * 2).Sum()` at decimal's own scale), a struct lambda parameter read through
its copy (`dates.FindIndex(d => d.Year == 2025)`, `spots.FindIndex(s => s.Total == 11)`, a
decimal member `s.Price > 10`, its type's own operator in `d > dates[0]`, also inside `&&`, `||`,
`!` and `?:` -- `s > spots[0] && s.X > 3`, and over locals), a lambda that answers a struct
(`spots.Select(s => s).First()`, `dates.Select(d => d.AddDays(1))`, the result a read-only copy),
or a struct the program holds through a class element (`trips.Select(t => t.Start).First()`,
`t => t.Start.AddDays(1)`, again a read-only copy; nothing written back), a lambda that answers
null (`trips.Select(t => t.Next.Next).First()`), an object compared with `null` -- in a lambda
(`roamers.FindIndex(p => p.Home != null && p.Home.City == "Lima")`) and at the frame -- by
reference, or by the type's own `operator ==` where it declares one, called with the null as C#
calls it,
methods of a number the evaluation computed (`nums.Select(n => n.CompareTo(5)).Sum()`,
`n.Equals(9)`, `n.GetHashCode()`, `7.CompareTo(5)`, CoreLib's own body interpreted -- a standing
rule since 2026-10-31), type arguments inferred from an array (`Array.FindIndex(prices, p
=> p > 2)`) and from a call in a lambda (`nums.Select(n => n.ToString())`), `nameof`, `default`, `is T`, patterns (`is null`,
`is not`, `is string s && s.Length > 2`, relational, property patterns), `switch` expressions,
tuples, struct copies, `$returnValue`, `$exception`, and Visual Studio's `, h` `, d` `, nq`.

What does not, today, each answered by a sentence saying so: assignment and increment (a
decision -- use the Variables view or `setExpression`); a LINQ chain whose *result* is a new
iterator or list (`nums.Where(...)` alone; `.Count()`/`.First()` on it work); `Order()`/
`OrderDescending()` (the catch rule; `Unsafe.AsRef`), `Distinct()` after an `OrderBy`
(`RuntimeHelpers.GetMethodTable`), and an `OrderBy` over `int?` keys (`Comparer<T>.Compare`, no
IL) or that sorts strings by themselves past the first (`words.OrderBy(w => w).ElementAt(2)`);
a lambda whose answer
its delegate boxes (a nullable or a struct returned as `object`); a decimal's
`CompareTo`/`Equals` inside a lambda body under `never` (a JIT placeholder,
`Type.get_TypeHandle`), and `GetHashCode()` of a computed `double`; `Span<T>`
elements beyond a program array's (`stackalloc`), and `ToList()`/`ToArray()` over a `Where`
(`Unsafe.As<TFrom, TTo>`, a JIT placeholder that reinterprets storage); positional,
list and slice patterns; `typeof`; unboxing and casts to a struct or an enum (`(int)o`); boxing a
struct by a cast.

An expression that throws -- a null dereference, an index past the end, a division by zero,
`int.MinValue / -1` or `% -1` (the runtime's `OverflowException`, since 2026-10-31), an
invalid cast, a `switch` with no matching arm, a call that throws, a lambda the expression wrote
whose body throws (`nums.Select(n => 10 / (n - n)).First()`) or reads through a null
(`trips.ConvertAll(t => t.Next.Next).Count`, `NullReferenceException`), a type initializer that throws (the
program's `TypeInitializationException`, opened to; `always`, or `onRequest` once the offer is
taken) -- is answered as Visual Studio
answers it, not refused: `'names[9]' threw an exception of type
'System.ArgumentOutOfRangeException'`, typed as Visual Studio types it -- the expression's
declared type, then the exception's, `string {System.ArgumentOutOfRangeException}` (decided
2026-10-31; worked out from declarations, never by evaluating: members and calls, a generic or a
LINQ extension method by the binder's own overload resolution and inference, `T?` lifting through
`?.` and operators, `??`; the exception's type alone where declarations do not say, and
everywhere with `throwTypeFormat: "thrown"`) -- and DAP's `presentationHint.attributes: ["failedEvaluation"]`; where the
program holds the exception (a call made in it threw), it expands to the exception object, with
`namedVariables` as any object has. A logpoint hole that throws prints the
same text in its braces. A breakpoint condition that throws stops, as a condition that cannot be
evaluated does, and the breakpoint says "The condition for a breakpoint failed to execute. The
condition was '...'. The error returned was ''x' threw an exception of type '...''" (Visual
Studio's behaviour; decided 2026-10-26), and with `logging.failedBreakpointConditions: true`
the Debug Console says it too, as vsdbg does. A property row whose getter throws, when an object is
expanded, reads the same way with the row's full expression -- `'raising.Refused' threw an
exception of type 'System.InvalidOperationException'`, marked a failed evaluation (it read
`<unavailable: the getter threw ...>` until 2026-10-26) -- in every mode where the getter runs: a
getter the interpreter runs alone is answered in every mode; one that needs a call made in the
program is refused under `never`, offered under `onRequest` (expanding the offer answers the
throw), and run under `always`; its type is the property's then the exception's, `int
{System.InvalidOperationException}`. A throw the interpreter raised itself (a getter that builds
and throws its exception, a division by zero) opens to an exception **made in the program** where
a call into it is allowed (`always`, or `onRequest` from the Debug Console or an expanded value;
decided 2026-10-31; never with `funcEvalMakeExceptions: false`): the exception the getter built, field for field, or for a null
dereference, a division by zero, an index past an array's end or an overflow the type's own `new
T()`, whose message is the runtime's. Limits: under `never`, a watch, a hover or a listing under
`onRequest`, a breakpoint condition or a logpoint, nothing is made and there is no object to open;
an invalid cast, a lambda body's throw and the engine's own reads (a member through a null, an
element past a list's end, `int.MinValue / -1` folded) have none in any mode; a made exception has no stack
trace (it was never thrown in the program), where Visual Studio's would show the getter's frames.

## Launching and attaching

- Launch a `.dll` or an apphost, with `args`, `cwd`, `env`, an `envFile`, in the internal console
  or VS Code's terminal (`console: integratedTerminal`, Linux and macOS, so the program can read
  input), stop at entry, run without debugging (`noDebug`).
- Attach by process id, by name (Linux, macOS), or to a process started paused for a debugger
  (`DOTNET_DefaultDiagnosticPortSuspend=1`, Linux and macOS).
- Debug the .NET processes the program starts (`autoAttachChildProcesses`, opt-in, Linux and macOS).
- The program's real exit code (Linux and macOS), `sourceFileMap` for a program built elsewhere, console
  lines for exceptions thrown (and modules loaded, if asked), every unread setting named.
- Preference settings for the choices recorded one way -- compiler-generated fields, a throw's
  type, the call budget, the writes that are a matter of policy, the Debug Console's lines --
  each defaulting to the recorded answer, in the launch configuration or a per-user settings
  file (CONFIGURATION.md, "Preference settings").

## For agents (experimental)

`hexdbg mcp`: an MCP server with launch, breakpoints, continue, a token-budgeted snapshot of the
stack and locals, evaluate, and a trace that collects a line's hits as a table without stopping
(`DESIGN.md` §11). Its tool set and defaults are not settled.

## Not there (yet)

Hot reload / Edit and Continue; dump (post-mortem) debugging; decompiling code without symbols;
mixed native and managed debugging; .NET Framework; data breakpoints; restarting a frame below
the top; a published extension and signed releases.
