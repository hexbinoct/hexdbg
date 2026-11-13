# A gathered `params` collection handed to a call made in the program -- measured, not built, the user's decision (2026-11-13)

The expanded form of a `params` parameter is built and landed (EVALUATOR.md, "the expanded
form of a `params` parameter"): overload resolution as C# does it, and the call carried with
the array the compiler would have built -- **on the interpreter's own heap**, like
`new[] { .. }` written in an expression (section 8 question 8, stage 1). That needed no
decision: nothing is allocated in the program and no call is made for it.

What is parked is what happens when the call cannot be interpreted and **has to be made in
the program** (`onRequest` on request, `always`). Escalation makes a frame with what the
program holds, plus what the user has decided it may make there: a string (step 5), a box of
a struct copy (`funcEvalBoxStructCopies`), an exception (decision (g)). A gathered array is
none of those, and today the frame is refused:

```
basket.Locked(1, 2, 3)   'System.Threading.Monitor.TryEnter_FastPath' has no IL body to interpret ...;
                         and 'Extensions.Basket.Locked', the call it was reached from, cannot be made in
                         the program in its place: its argument 1 is an object this evaluation built
                         (section 8 question 8), which exists nowhere in the program
basket.Locked(pints)     3        (the program's own array: made, and answered)
```

**There is no patch in this directory.** The measurements below say why one for the array
alone would not have been the useful half, and the design note at the end says what one needs.

## Measured (linux-x64, .NET 10.0.13, this branch)

`compiler_sweep.py --set strings` under `always`, the 42 CoreLib `params` expressions plus the
nine of the original set (`"abc".Split(',').Length` x7, `string.Join(",", vi, vd)` x2): the C#
compiler answers all 51 but two (`string.Join(",")`, `string.Concat()`: CS0121, which hexdbg
says too). hexdbg: no wrong answer; **15 answer, 34 are refused**. 31 of the refusals are
expanded calls, each refused after it was bound as the compiler binds it:

| Rows | Where the interpretation stops | Why the call is not made in its place |
|---:|---|---|
| 14 | `localloc` (`String.Split`, `String.Format`, `Path.Combine`: a `stackalloc` in CoreLib) | "its argument N is a copy of a struct the evaluation holds ... a field of it is a managed pointer the evaluation holds" -- the gathered **span** |
| 10 | the address of a field of a string the evaluation built (`string.Join(",", ..)`: the literal separator) | the span |
| 4 | a JIT placeholder (`Unsafe.AsRef` in `Join(char, ..)`; `Type.get_TypeHandle` in `Concat` of five) | the span |
| 3 | the address of a copy (`"xyabyx".Trim('x', 'y')`) | the span |

(31 = 14 + 10 + 4 + 3. The other three are not expanded calls: `string.Format("{0}", vi)` and
`string.Format("{0}{1}{2}", 1, 2, 3)` are `Format(string, object..)`, no `params`, and stop at
`Unsafe.AsRef`/`Unsafe.As` as `Format("{0}-{1}", vi, vd)` did before; and
`string.Format("{0}{1}", pwords)` is refused at the binding -- C# 14 takes the `string[]` as
the `ReadOnlySpan<object>` itself, a conversion not carried.)

**Every one of the 31 is a `params ReadOnlySpan<T>` overload.** On .NET 9 and 10 CoreLib
declares one beside nearly every `params T[]`, and C# 13 prefers it. So on these runtimes:

- making the gathered **array** in the program (decision A below) answers **none** of the 31.
  It answers `basket.Locked(1, 2, 3)` and its kind: a `params T[]` method of the program's
  own, or of a library that has no span twin, whose body the interpreter cannot finish;
- a gathered **span** cannot be handed to a func-eval by anything: `ICorDebugEval` takes
  values and references, a ref struct can be neither boxed nor referenced, and the recorded
  measurement stands (`struct_return` (b), "a ref struct ... stay refused").

The 15 that answer need nothing from this: normal forms (`string.Join("-", pwords)` "a-b-c",
`string.Concat(pobjects)`, `Path.Combine(pwords)`, `string.Format("{0}{1}", pobjects)`), non-
`params` overloads C# prefers (`"xxabxx".Trim('x')`, `string.Concat("a", "b")`,
`Path.Combine("a", "b")`), `" ab ".Trim()`, and `"".Split(',').Length` (the one expanded call
whose body returns before its `stackalloc`).

For scale, the same question for the program's own methods: `compiler_sweep.py --set params`,
318 expressions under `never`, 302 agree with the compiler and none of the 16 refusals is this
one -- a body the interpreter can run never asks.

## The decisions

**A. May a gathered array be made in the program for a call that is made there?**
`ICorDebugEval2::NewParameterizedArray`, then each element written into the new array -- an
array nothing in the program refers to, so the same kind of act as step 5's string and box:
an allocation, no write to anything the program holds. What is different from a string: its
elements are written by the debugger (`SetValue` into the new array), and an `object[]` element
that is a number needs its own box made first. Under the same modes as the call, never on its
own, one array per request. What it answers today: `params T[]` methods that must be made
whole. Honest difference to record with it: C#'s `Array.Empty<T>()` for no arguments is a
shared object in the program; a made zero-length array is not that object.

**B. What should a `params ReadOnlySpan<T>` call that must be made in the program do?**
This is the one that decides `Split(',')`, `string.Join(",", a, b)` and `string.Format` with
four values. The choices seen:

1. **Stay refused** (today). True, and the sentence names the wall.
2. **Make the array overload of the same name instead**, where the type declares one whose
   parameters are the same but for `T[]` in place of the span (CoreLib does, for all 31 rows).
   It is what a C# 12 compiler emits for the same source, what netcoredbg and sharpdbg bind
   (neither knows the C# 13 preference), and CoreLib keeps the two bodies equivalent -- but it
   is **not the method this program's compiler called**, and nothing checks that a library's
   two overloads agree. Needs A as well.
3. **Take the walls down instead**, so the span overload is interpreted to the end and nothing
   is made: `localloc` (14 rows here, and the 14 `ToString("N2")` rows of the `strings` set),
   the address of a field of a string the evaluation built (10), the two placeholders (4), the
   address of a copy (3). No decision needed for any of them -- each is interpreter work, and
   each also answers under `never` -- but it is four pieces of work, not one.

2 and 3 are not exclusive; 3 is the one that keeps "interpret as much as possible, make the
least call". The agent that measured this would do 3's `localloc` first (28 rows of the
`strings` set end there) and ask about A separately, since A is small and stands alone.

## What a patch for A needs (not built)

The planner that decides whether a frame can be made (`eval/memory.rs` `plan_call`, the
`Value::Built(_) => "is an object this evaluation built"` arm) sees the *handle* of a built
object, not the interpreter's heap: `DebuggeeMemory` is called from inside the interpreter's
loop and has no view of `Interpreter::built_elements`. A box is planned from a `Value::Struct`,
which carries its fields; an array does not carry its elements. So A is not a third arm beside
`Planned::String`/`Planned::Box`: the interpreter has to hand the elements of a built array to
`Memory::call_out`/escalation with the arguments (as `exception_in_program` is given the
interpreter), and then the rest mirrors the box path -- a `Prerequisite::Array`, a spec keyed
by element type and elements, `funceval::want_array`/`made_array`, a round of its own in
`session.rs` (`make_box`'s neighbour), `CallArg` for the pooled handle, and the "a frame that
needs one is taken only where no frame further out can be made without one" rule extended to
it. Tests would be `params_calls.rs`
`a_gathered_collection_is_not_handed_to_a_call_made_in_the_program`, turned round.

## Not measured

- .NET 8 (no `params` spans: every row above would bind to the array overload, and A alone
  would decide them). The corpus targets net10.0 and net9.0 only.
- The Mac and Windows: nothing here is platform-specific, but nothing here was run there.
- Jellyfin or `bench_web`: how often a real application's watch writes an expanded call whose
  body the interpreter cannot finish.
