# The expression evaluator — Phase 3, in Rust

> **Decided 2026-09-10 (Windows, office), in discussion; kick-off 2026-09-11.** Phase 3 is
> built in Rust, without the Roslyn front half `ROADMAP.md` B3 assumed, and without emitting
> IL at all. The user's expression is walked as our own AST; an IL interpreter runs only the
> methods that already exist in the debuggee; a real func-eval is the fallback. Roslyn is used
> once, offline, as a parse oracle. This file is the plan; `ROADMAP.md` §B and
> `WHY-RUST.md` carry the pointer. Nothing here is implemented yet.

## 1. Why now, and why this shape

The suite is the to-do list, and it says where the value is: **4,232 recorded `gap`
entries sit on a hexdbg pairing, and one class of 2,517 is the Phase 1 evaluator refusing
what it does not do** — properties, method calls, indexers, generic type names — with
~1,305 more naming a func-eval as the reason. Every remaining Phase 2 item together is a
rounding error next to that, and everything else that is blocked — `[DebuggerTypeProxy]`,
string assignment, `$exception` in `evaluate`, the property half of a `Static members`
node, hex formatting once a corpus asks — is blocked on this. Phase 4, the agent surface,
which is the point of the project, is gated on it.

`ROADMAP.md` §B laid out three paths and recommended B3, "compile and interpret IL": a
Roslyn front half emitting IL for the expression, an interpreter running it, func-eval
only when user code must run. Two things changed between then and now:

1. **Roslyn is C#, the engine is Rust**, and `WHY-RUST.md`'s ledger did not price a
   managed sidecar for parsing and binding. A sidecar process is a second runtime to ship,
   start and keep alive on three platforms; a Rust parser for the *expression* grammar is a
   bounded piece of work with an exact oracle to check it against.
2. **We do not need to compile the expression.** What B3 wanted the emitted IL for was to
   have *something to interpret*. But the expression the user typed is ours: we can walk
   its AST directly, reading fields and elements out of debuggee memory as `values.rs`
   already does. The only IL that needs interpreting is IL that **already exists in the
   debuggee** — a property getter, `ToString()`, a `DebuggerTypeProxy` constructor,
   `Enumerable.Where`. That is what sharpdbg's `IlInterpreter` does, and it is why sharpdbg
   views every collection and honours every attribute while netcoredbg func-evals its way
   into mutating the exception it is displaying (netcoredbg#238).

So: **a Rust C# expression parser, a binder over the metadata the engine already reads,
and a Rust CIL interpreter over debuggee memory, with `ICorDebugEval` as the fallback for
the calls the interpreter cannot make.** The lambda/LINQ gate in §4B is the place the two
halves meet, and it is the case func-eval structurally cannot serve without compiling: the
lambda body is our AST, `Where` is BCL IL, and the interpreter calls *back* into the AST
evaluator to invoke the delegate.

## 2. What exists today

| | |
|---|---|
| `crates/engine/src/eval.rs` (281 lines) | Phase 1: a tokenizer (`Ident . [ ] , Int`) and a chain walker. Identifiers, fields, statics through a type name, array `Length`, integer indexing; `list.Count` and `list[i]` through the collection view. Everything else refused with a message saying why. |
| `crates/engine/src/values.rs` (2,111) | Reading values out of the debuggee: peel, describe, expand, the view layouts, `Source` paths that re-fetch after a write. This is the memory model the interpreter reads through. |
| `crates/engine/src/metadata.rs`, `types.rs` | Type and member metadata through `IMetaDataImport`; the hierarchy walk; generic instantiations via `ICorDebugType`. The binder's raw material. |
| `crates/engine/src/condition.rs` (533) | Breakpoint conditions, which have their own small expression support today. Expected to become a consumer of the new parser at M1. |
| `crates/ppdb` | Portable PDB: sequence points, hoisted locals, scopes. |
| `difftest/` | The spec. Every expression in every scenario's `evaluate` list, judged against two oracles; 2,517 entries waiting to re-open as they are answered. |

## 3. Architecture

Three pieces, two of them new crates in the workspace with a trait between them, one
inside the engine because it needs the engine's metadata.

```
crates/csharp-expr      lexer + parser  →  AST            no semantics, no engine dependency
crates/cil              CIL interpreter over `trait Memory`   no engine dependency
crates/engine/src/eval/ binder + AST evaluator + the Memory impl over ICorDebug + fallback
```

**`csharp-expr`.** The C# *expression* grammar: literals, identifiers, member access,
invocation, indexing, `new`, casts, unary/binary/conditional operators, `is`/`as`, `?.`,
`??`, lambdas, string interpolation, tuples, `default`, `nameof`, `typeof`, generic
arguments, the `$exception` / `$returnValue` pseudo-variables. Not statements, not
declarations, not queries in `from … select` form (the method-chain form is invocation).
Produces an AST with spans; produces diagnostics Roslyn would recognise. **Oracle: Roslyn,
offline** (§5).

**`cil`.** ECMA-335 partition III: the opcode set, a stack, frames, locals, arguments,
exception regions, generics by instantiation. Everything it touches goes through a trait:

```rust
pub trait Memory {
    fn read_field(&mut self, obj: Ref, field: FieldId) -> Result<Value>;
    fn read_element(&mut self, arr: Ref, index: &[u32]) -> Result<Value>;
    fn read_static(&mut self, ty: TypeId, field: FieldId) -> Result<Value>;
    fn method_body(&mut self, method: MethodId, inst: &Instantiation) -> Result<Body>;
    fn resolve(&mut self, token: Token, scope: &Scope) -> Result<Resolved>;   // types, members, strings
    fn call_out(&mut self, method: MethodId, args: &[Value]) -> Result<Value>; // the fallback
    fn invoke_delegate(&mut self, d: &Delegate, args: &[Value]) -> Result<Value>; // back into the AST evaluator
}
```

The engine implements it over `ICorDebug` (reads are `values.rs` calls; `call_out` is
`ICorDebugEval`). Unit tests implement it over an in-process arena, so opcode semantics are
tested without a debuggee. Anything the interpreter must not do in a debuggee — allocate
without asking, call native code, touch threading, run a static constructor, write to
memory it did not create — is a `call_out` or a refusal, never a guess.

**`engine/src/eval/`.** The binder: name lookup in the frame's scope (locals, `this`,
hoisted locals, statics of the enclosing types, namespaces), member lookup through the
hierarchy, overload resolution and implicit conversions to the extent the corpus asks for,
and the evaluator that walks the bound tree: reads through `values.rs`, calls into `cil`
for getters and methods, materialises lambdas as `Delegate` values the interpreter can
hand back through `invoke_delegate`, and hands anything else to the fallback. The refusal
messages Phase 1 is known for stay: a failure says why (netcoredbg#240 is the counter-example).

**What is deliberately not here.** No IL emission. No Roslyn at runtime. No C# statements,
so no assignment inside expressions beyond what `setExpression` already routes to `set`.
No duck-typing of types by field names, as `collections.rs` already refuses to do.

## 4. How it is verified, arm by arm

This project does not assert; it diffs. Each piece has an oracle.

| piece | oracle | how |
|---|---|---|
| parser | **Roslyn**, offline | `tools/roslyn-oracle/`, a small C# tool: `CSharpSyntaxTree.ParseText` of an expression, the tree dumped as JSON (kind, span, children). A Rust test diffs our AST against it over a corpus: every expression in every scenario's `evaluate` list, plus the expression inputs harvested from Roslyn's own parser tests. Never run inside the debugger. |
| binder + evaluator | **difftest**, as it is | sharpdbg's interpreter and netcoredbg's func-eval are the arms. The 2,517 entries re-open as expressions start to be answered; each re-opening is a triage item, per class. Nothing is bulk-accepted. |
| interpreter | ECMA-335 by unit test; **the CLR** by diff | Opcode semantics against the arena `Memory`. Then the same expression evaluated by the interpreter and by a real func-eval (`call_out`) on the same stop must agree; a disagreement is a divergence at that path, judged like any other. |
| latency | func-eval | The number `ROADMAP.md` §B cares about: "func-eval is the single largest source of both latency and deadlock". Interpreter vs `ICorDebugEval` for the same getter, on the same stop. Parser vs Roslyn is a fair race too, and fun, but not load-bearing. |

**The gate stays:** `list.Where(x => x.Id > 5).Select(x => x.Name).ToList()` in a watch,
green on the hexdbg arm, before Phase 3 is called done.

## 5. Milestones, in order, chosen by count

**The breakdown is done (2026-09-12, Windows), and it is `difftest/tools/survey_evaluator_gaps.py`,
not a one-off count** — re-run it after every milestone and the numbers move under you as
the class re-opens. The order below is unchanged, but it is now measured rather than
assumed, and one sentence in it was measured **wrong**: properties were "expected to be
the largest slice" and are the *smallest* of the three.

| closes | entries | where they are |
|---|---|---|
| **M1** parser | **1,000** | 251 expressions, `nc-evaluate` 199 / `nc-evalarraysindexers` 28 / `nc-sizeof` 24 |
| M2 properties | 436 | 32 in the evaluator class, 404 at *expansion* paths under ten other notes |
| M3 method calls | 767 | 157 expressions over five scenarios, `nc-generic` 78 and `nc-evaluate` 59 |
| M4 indexers | 697 | 181 expressions, **all but nine in `nc-evalarraysindexers`** |
| M5 lambdas | 0 | nothing recorded; the gate is a new scenario, not a backlog item |
| M6 the rest | 98 | string assignment (77) and the tree-backed views (21) |

Three things the counts say, none of which were obvious:

1. **The parser alone is the largest single slice** — bigger than any of M2–M4. A thousand
   entries are refused on their *shape*, before any member lookup: `true && false`,
   `-decimalUnary`, `sizeof(int)`, `"test" + ""`, `a?.b`, and every whitespace variant of
   an index the engine already answers (`array1[ 1 ]`). M1 is not a prelude to the real
   work, it *is* a quarter of the recorded work.
2. **M4's lead over M2 is one test's spacing variants.** 688 of its 697 come from
   `nc-evalarraysindexers`, which asks the same handful of indexers under a dozen spellings
   each (`twoDimInt[1,1]`, `twoDimInt[ 1, 1 ]`, `twoDimInt[1, 1]`, …). Count entries and
   indexers look urgent; count *what has to be built* and they are one type's `get_Item`.
3. **The order stays M2 → M3 → M4, and now for a stated reason rather than a guess.** An
   indexer *is* a property getter that takes arguments, so M4 is M2's getter interpretation
   plus M3's argument binding and overload resolution; building it first would mean building
   both anyway, out of order. M2 is also the only one of the three that closes gaps at
   expansion paths, which every scenario walks — 436 entries under ten notes across the
   suite, against M4's one scenario.

**The survey also found 56 entries (14 expressions) that are stale**, and the harness's own
`python -m difftest.stale captures-win --only nc-evalarraysindexers` agrees and counts 84
in that file: `List<T>` indexing has been answered since `5c8b029` and those entries still
carry the refusal. They are **not** pruned, because only the Windows archive is current
(NEXT.md: never prune against an archive older than the engine that recorded the entries).
Re-triage them when that scenario is next triaged, or after the Mac re-dumps.

- **M0 — the skeleton. One pair of hands, no fan-out.** The two crates with their public
  types: tokens, AST, spans, diagnostics; the `Memory` trait and the VM core (stack, frames,
  a dozen opcodes, exception regions stubbed); the arena `Memory` for tests; the Roslyn
  oracle tool and the parser corpus. `cargo test` green, difftest untouched.
- **M1 — the parser, complete to the expression grammar**, oracle-green over the corpus.
  `condition.rs` and `eval.rs` switch to it; Phase 1 behaviour unchanged (the suite says so).
- **M2 — properties.** Getters interpreted; `x.Message`, `set.Count` on every layout,
  `Nullable<T>.HasValue`, `Span<T>.Length`. 436 entries, and the only one of M2–M4 that
  reaches *expansion* paths: an object that lists its properties next to its fields is
  210 entries on `System.Exception` alone.
- **M3 — method calls.** `ToString()`, overload resolution, implicit conversions, `static`
  methods through a type name including generic type names. 767 entries, the widest spread:
  five scenarios, and 261 of them carry generic arguments (`schofmy.retu<string>("abc")`),
  so the binder's generic inference is not a late refinement here.
- **M4 — indexers.** `dict["c"]` through the real indexer with the real comparer (the
  reason `collections.rs` refuses a rendered-key match), `Span<T>` indexing, `this[int]` on
  user types. 697 entries but concentrated: `IndexAsString` 168, `TwoDimInt` 140,
  `SimpleInt` 100, the four `Dictionary<K,V>` instantiations 200, `SortedList` 80.
- **M5 — lambdas and LINQ.** The gate. Delegates as AST closures; `invoke_delegate`.
- **M6 — what was waiting on this.** `[DebuggerTypeProxy]` (construct the proxy by
  interpreting its constructor, `call_out` if it allocates); string assignment via
  `NewString` in the fallback; `$exception` in `evaluate`; the property half of a
  `Static members` node; `DebuggerDisplay` fragments that needed a call.

Each milestone ends the same way: full suite, triage per class, README, commit — and
`python difftest/tools/survey_evaluator_gaps.py`, whose numbers are the next milestone's
brief and whose `stale` row is the re-triage list the milestone just created.

## 6. The fan-out rule

**Parallel agents after M0, never before.** Before the AST, the token set, the trait and
the VM core exist, parallel work produces four incompatible designs. After M0 the work
splits cleanly and each split has its own differential corpus:

- parser, by grammar area (operators; lambdas; interpolation; generics) — against the
  Roslyn oracle;
- interpreter, by opcode family (arithmetic; branches; object model; exceptions; generics)
  — against the arena tests and the CLR diff;
- binder, by feature (lookup; overloads; conversions; indexers) — against difftest.

One integrator owns `Memory`, the AST and the suite; every branch must leave the suite
green; triage is not delegated, because a verdict is a human judgement and the harness is
the point.

## 7. Separate repositories, later

`csharp-expr` and `cil` are useful outside a debugger — a C# expression parser in Rust, a
CIL interpreter over a memory trait — and are meant to be published as their own crates
under MIT. They start as workspace crates because the trait is the thing that will move
during M0–M5, and a repo per crate now is CI and release overhead for nothing. They spin
out when the API stops moving, with attribution for anything read from sharpdbg (MIT; the
oracle rule in `CLAUDE.md` applies: read, never copy the fix). Public repos are fine for
Actions; the private-repo rule is unaffected.

## 8. Open questions for the design session

Settle these in M0, in writing, before code that depends on them:

1. **Value types by value.** A getter on a struct local runs against a copy; where does the
   copy live and when is it written back (never, for an evaluation)?
2. **Generic instantiation.** The interpreter needs a concrete `Instantiation` for every
   generic method body; `ICorDebugType` gives the value's, but a generic *method* called
   with inferred arguments needs the binder to infer them.
3. **Static constructors.** The recorded 35-entry class: a static of a type whose `.cctor`
   has not run. The interpreter must not run it; the answer is the field's default and a
   note, or a refusal. Decide which and record it.
4. **Exceptions inside interpreted code.** A thrown exception is a failed `evaluate` with
   the exception named in the message — never `success: true` with the exception as the
   value, which is netcoredbg#239 and the recorded sharpdbg transport finding.
5. **Runaway interpretation.** An instruction budget and a wall-clock budget, and what the
   response says when either is hit.
6. **Fallback thread affinity.** `ICorDebugEval` runs on the stopped thread; a `call_out`
   from inside an interpreted frame must not deadlock on the interpreter's own state.
7. **`$returnValue`.** `ICorDebugCode3::GetReturnValueLiveOffset` /
   `ICorDebugILFrame3::GetReturnValueForILOffset`; whether it is Phase 3 or its own item.

## 9. Kick-off checklist, 2026-09-11

1. ~~Break the 2,517 down by expression kind; pick M2–M4's order from the counts and write
   it into §5.~~ **Done 2026-09-12** (Windows), as `difftest/tools/survey_evaluator_gaps.py`
   rather than a one-off pass, because the numbers move after every milestone. §5 carries
   the table; the order is unchanged and one of its sentences was measured wrong. It reads
   the engine's live answers out of `captures-win`, not the notes, which is also how it
   found 56 stale entries.
2. Answer §8 in this file.
3. M0: create `crates/csharp-expr` and `crates/cil` with their public types and the trait;
   the arena `Memory`; `tools/roslyn-oracle/` and the parser corpus. Suite untouched, green.
4. Only then fan out, per §6.
