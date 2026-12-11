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
| `crates/engine/src/eval/` (was `eval.rs`, 281 lines) | Phase 1's chain walker — identifiers, fields, statics through a type name, array `Length`, integer indexing, `list.Count` and `list[i]` through the collection view — and, behind it, what Phase 3 has added: `fold.rs`/`primitive.rs`/`decimal.rs` (M1b), `memory.rs`/`getter.rs` (M2a). The hand-written tokenizer is gone; parsing is `csharp-expr`'s since M1. Everything still unanswered is refused with a message saying why. |
| `crates/engine/src/values.rs` (2,111) | Reading values out of the debuggee: peel, describe, expand, the view layouts, `Source` paths that re-fetch after a write. This is the memory model the interpreter reads through. |
| `crates/engine/src/metadata.rs`, `types.rs` | Type and member metadata through `IMetaDataImport`; the hierarchy walk; generic instantiations via `ICorDebugType`. The binder's raw material. |
| `crates/engine/src/condition.rs` (533) | Breakpoint conditions, which have their own small expression support today. Expected to become a consumer of the new parser at M1. |
| `crates/ppdb` | Portable PDB: sequence points, hoisted locals, scopes. |
| `difftest/` | The spec. Every expression in every scenario's `evaluate` list, judged against two oracles; 2,517 entries waiting to re-open as they are answered. |
| **`crates/csharp-expr`** (M0, 2026-09-12) | Spans, tokens, the AST, diagnostics, and a complete lexer. No parser yet — that is M1, and its oracle is already here. |
| **`crates/cil`** (M0, 2026-09-12) | The `Memory` trait, the CLR stack types, the opcode decoder, the interpreter loop and `Budget`, plus `Arena` — an in-process `Memory` that makes "this needed no func-eval" an assertion rather than a claim. |
| **`tools/roslyn-oracle`** (M0, 2026-09-12) | Roslyn's reading of an expression as JSON Lines, offline. Its output over the 1,222-expression corpus is committed, so the parser's test needs no .NET SDK. Since M1b it also has `--constants`, which reports the type, value and diagnostic C# gives an expression — the whole specification of primitive evaluation. |
| **`crates/engine/src/eval/memory.rs`** (M2a, 2026-09-13) | `cil::Memory` over `ICorDebug`: fields, elements, statics, IL bodies, token resolution, virtual dispatch. Its `call_out` **refuses** — the one place a func-eval could enter, held shut, so "this needed none" stays true of the whole path and not just of the arena. |
| **`crates/engine/src/eval/getter.rs`** (M2a/M2b, 2026-09-13) | Property lookup through the Property table, and the getter run through the interpreter. The field is tried first, so an auto-property keeps its live, expandable value. M2b added `listed_on`, the rows a type contributes to an expansion, and `Asked`, which is why a refusal names the property in a watch window and only the reason in a tree. |
| **`crates/engine/src/eval/binder.rs`** (M3a, 2026-09-14) | Which method a call names: the chain shape that contains a call, name lookup up the hierarchy and out through the enclosing scopes, C# 12.6.4 overload resolution, argument conversion at the call site, and the run through `Interpreter::invoke`. `Receiver` has three cases because C# treats `x.M()`, a bare `M()` and `T.M()` as three different situations, and collapsing the first two answers CS0176 with a number. |
| **`crates/engine/src/eval/intrinsic.rs`** (M3a, 2026-09-14) | The methods answered in *our* process instead of the debuggee's, and the rule for what may be one. `String.Concat` allocates and `Int32.ToString` reaches an internal call, so neither can be interpreted and neither should be func-evaled; recognising them is the third way, and it is what closes M2b's `Person.Full` boundary. |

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
arguments, patterns after `is` and `switch` expressions (2026-10-25), the `$exception` /
`$returnValue` pseudo-variables. Not statements, not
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
so no assignment inside expressions beyond what `setExpression` already routes to `set` --
and, with `enableDebugConsoleAssignment: true` (2026-11-01, NEXT.md's question 9; off by
default), one top-level `target = value` typed in the Debug Console, routed to that same
`set` by the protocol layer (`eval::top_level_assignment`), never from a watch or a hover.
No duck-typing of types by field names, as `collections.rs` already refuses to do.

## 4. How it is verified, arm by arm

This project does not assert; it diffs. Each piece has an oracle.

| piece | oracle | how |
|---|---|---|
| parser | **Roslyn**, offline | `tools/roslyn-oracle/`, a small C# tool: `CSharpSyntaxTree.ParseText` of an expression, the tree dumped as JSON (kind, span, children). A Rust test diffs our AST against it over a corpus: every expression in every scenario's `evaluate` list, plus the expression inputs harvested from Roslyn's own parser tests. Never run inside the debugger. |
| binder, *before it is written* | **the C# compiler**, offline | `tools/lowering-oracle/`, added 2026-09-14. A snippet in, its IL out: `dotnet run --project tools/lowering-oracle -- --ask 'dict["c"]'` answers `callvirt Dictionary<string,int>::get_Item(!0)`. This is the one oracle here that is **predictive rather than forensic** — every other row scores something already built, and this one says what to build. M3a learned by refusal that `$"{First} {Last}"` lowers to `String.Concat` while `$"({X},{Y})"` lowers to a `DefaultInterpolatedStringHandler`; M4 can ask before it starts. Answers are committed (`corpus/lowering.jsonl`), so they read on a machine with no SDK. |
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
| M4 indexers | 697 -> **8** | 181 expressions, **all but nine in `nc-evalarraysindexers`**. Closed 2026-09-18; the 8 left are two expressions of one type and are the throw-presentation class, not indexer work. |
| M5 lambdas | 0 | nothing recorded; the gate is a new scenario, not a backlog item. **Measured 2026-09-19**: sharpdbg answers the `List<T>` predicate methods, netcoredbg cannot parse a lambda, and LINQ is unreachable in a program that does not already use it. `NEXT.md` item 15 is the brief. |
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
  **Done, 2026-09-12.** The parser: recursive descent with precedence climbing, speculation
  with rewind for the three ambiguities (`(` as paren/cast/tuple/lambda, `<` as less-than or
  type arguments, `x` as identifier or lambda parameter), **1,393 expressions rendering
  identically to Roslyn's parse**. Then the engine: `eval.rs` and `condition.rs` both parse
  with it, **37 of 37 scenarios green, zero untriaged**, which is the suite saying Phase 1
  behaviour is unchanged rather than the author saying it. Two hand-written tokenizers are
  gone (five token kinds in `eval.rs`; a character scanner in `condition.rs` that needed its
  own quote and bracket handling so `text == "a || b"` would not split on the `||` inside the
  string), and `condition.rs`'s hand-written `unescape` with them.

  **The work was in *not* changing anything a client sees**, because difftest's entries are
  fingerprinted on the engine's exact refusal text and a reworded sentence re-opens hundreds
  of judgements. Three traps:

  * **`this` and `int` are keywords to a real parser** and were plain identifiers to the old
    tokenizer. `this.int_i` is in the corpus and had to keep working; `int.MaxValue` had to
    keep failing by name ("The name 'int' does not exist in the current context") rather than
    as a Phase 1 refusal. **Superseded 2026-10-04:** a predefined type keyword is now the
    binder's `Root::Keyword` and names its framework type, so `int.MaxValue` answers (a
    literal field, read from its metadata Constant row), `string.Empty` reads CoreLib's
    static, and `string.IsNullOrEmpty(s)` / `object.ReferenceEquals(a, b)` call. A dotted
    name the frame's module does not declare is read as fully qualified in any loaded module
    (`System.Math.Max`, `System.Array.IndexOf`). The same day, the `using` directives in force:
    `ppdb` reads the ImportScope table and each LocalScope's import scope (a method with none
    borrows its file's), and `type_prefix` looks the first segment up under each imported
    namespace, scope by scope, innermost first, between the frame's module and a fully
    qualified name -- `Math.Max`, `String.Empty`, `Math.PI` (a `const`, answered from its
    metadata Constant row in the Phase 1 walk too). Two namespaces of one scope supplying
    the name is CS0104, refused in C#'s words. Then aliases and `using static`: a scope's
    `using X = Type;` and `using X = Namespace;` are asked before its namespaces, and a
    simple name the frame does not define -- `Max(3, 7)`, `PI` -- is tried on each
    `using static` type (`corpus/Usings`, `scenarios/usings.json`). Not read: a `using static`
    or alias whose target is a generic instantiation (a TypeSpec), and C#'s merging of two
    `using static` types' method groups into one overload set -- the first type that has
    the name answers. No scenario asked a keyword-type member, so no recorded row moved.
  * **A condition hands each operand to the evaluator as the text the user wrote**, sliced
    from the source by span, because the recorded messages quote it: `i + 1 == 2` still says
    "'i + 1' is not evaluated: Phase 1 supports ...", not something about `+`. It costs a
    re-parse per operand per hit, which M2 removes by giving `eval` an entry point that takes
    an `&Expr` — it needs one anyway.
  * **`=`, `&`, `|` and a `!` after a value are still refused before parsing**, by name,
    because "'i = 5': '=' is not an operator a breakpoint condition supports" beats a parse
    error about the token after it. That check reads the lexer's tokens now, which is exactly
    what let the quote handling go.

- **M1b — the primitive evaluation M1 left behind. Done, 2026-09-12.** The other half of
  those 1,000 entries: what `1u + 1`, `-(byte)3`, `sizeof(decimal)`, `"test" + ""` and
  `+10.5m` *mean*, as against what they parse to. Three new modules under
  `crates/engine/src/eval/` — `primitive.rs` (the C# operator rules), `decimal.rs`
  (`System.Decimal`, which Rust has no primitive for) and `fold.rs` (the tree walk) — and
  a second Roslyn oracle. `cargo test` 145, from 121.

  **The oracle is the milestone.** `tools/roslyn-oracle --constants` binds each expression
  in a real `CSharpCompilation` and reports three things: the type C# gives it, the value
  C# folds it to, and the diagnostic C# reports when the operator does not apply. That is
  the entire specification of primitive evaluation, obtained from Roslyn rather than
  transcribed from the standard by hand, and it is what makes the Rust test a diff instead
  of an assertion. **5,110 cases: 4,713 agree, 77 are correctly outside the subset, 320
  are deliberate divergences that the test requires to still be there.**

  **The corpus is a grid, on purpose, and M1's negative control is why.** `*` sharing
  `+`'s precedence passed the whole 1,222-expression suite corpus because nothing in it
  mixed two arithmetic levels. The same trap was waiting here and is worse: `1 + 1` and
  `2 * 2` — nearly everything the suite asks — are both `int op int`, and an
  implementation that promoted every operand to `long` would have passed all of them. So
  `tools/gen_primitive_corpus.py` writes out every primitive type against every primitive
  type for every operator, in both orders. Most cells are errors, and **the errors are as
  much the point as the values**: they are what says a refusal is the *right* refusal
  rather than an unimplemented one.

  **And the grid still was not enough — difftest caught what it could not.** `??` was
  answered by returning the left operand whenever it was not null. That is right on every
  example, because a value type is never null, and that is *precisely* why C# reports CS0019
  for `test_int ?? x`: an `int` can never be null, so the operator has nothing to do. The
  corpus missed it because `??` was only ever asked with a `null` or a `string` on the left
  — the same shape of blind spot as M1's precedence bug, in a corpus written specifically to
  avoid it. netcoredbg refused those expressions, hexdbg answered them, and the differ made
  the disagreement unavoidable. `??` is in the operand-type grid for every type on both
  sides now. **The lesson is not that the grid failed; it is that the two instruments catch
  different things, which is the argument for having both.**

  **Six rules it got wrong first, each caught by a cell of that grid:**

  * **`1u + 1` is `uint`, not `long`.** Binary numeric promotion says `uint` and `int` meet
    at `long` — but `1` is a *constant* that fits in `uint`, and §10.2.11's implicit
    constant expression conversion converts it instead of widening the pair. So whether an
    operand is a constant changes the operator's result type, and `Operand` carries that
    flag for no other reason. `1u + intLocal` really is `long`, and a unit test pins both.
  * **`sbyte + ulong` is CS0034 and `sbyte & ulong` is CS0019** — two different sentences
    for what looks like one mistake. `+` has `float`, `double` and `decimal` overloads, all
    three of which apply and none of which is better, so it is *ambiguous*; `&` has no such
    overloads, so nothing applies at all.
  * **A shift count must be implicitly convertible to `int`, not merely fit in one.**
    `1 << 2u` is CS0019 though 2 fits an `int` a hundred times over. `1 << 'a'` is fine,
    and is 2, because the count masks to the width (`97 & 31`).
  * **`(byte)300` is 44 but `(byte)-3.9m` throws.** Integral narrowing wraps; a
    decimal-to-integral conversion is *always* checked in .NET and throws in unchecked code
    too. The two casts look identical until you ask what the source type was.
  * **`(decimal)3.9f` is `3.9`, not `3.900000`.** A float converts through its significant
    digits — 7 for `float`, 15 for `double` — which is also why `(decimal)0.1` is `0.1` and
    not the 0.1000000000000000055511151231257827 the double actually holds.
  * **`true || 2` is CS0019 even though the right operand is never needed.** A short
    circuit skips the *evaluation* and never the type check, which is also what keeps
    `false && (1 / 0 == 0)` a `false` rather than a division by zero. Separating those two
    is why the fold does not simply return early.

  **The four places we do not follow Roslyn's answer are listed and asserted, not tolerated**,
  and the test fails if one of them stops happening as loudly as if a new one appeared. They
  are **not the same kind of thing**, and calling them all "divergences from Roslyn" flattened
  a distinction worth keeping: two are our own scope decisions, one is Roslyn answering a
  different question from the one a debugger asks, and one is a case the language does not
  specify at all.

  * **A watch expression is not a constant expression** (85 cases). *Roslyn is answering a
    different question.* C# evaluates constant expressions in a checked context whether or
    not they say so, so Roslyn answers `2147483647 + 1` with CS0220 — but the same text in
    ordinary code wraps to `-2147483648`, and a watch window is ordinary code. The oracle
    therefore emits a second column, the same expression folded inside `unchecked(...)`, and
    that is the column we follow. A divergence from Roslyn's *constant folding*, not from C#.
  * **Nullable types are out of the subset** (216 cases). *Our scope decision.* `3 + null` is
    an `int?` by a lifted operator. Handed back rather than answered — but `x == null`,
    `x != null` and `s + null` *are* answered, because they are what a watch on a
    possibly-null field actually asks, and `testString1 + testString2` with a null
    `testString1` is "test" rather than a null reference.
  * **Float-to-integral saturates** (18 cases). ***Nobody* specifies this, and that is the
    point.** C#'s explicit numeric conversions (§10.3.2) say an out-of-range conversion in an
    unchecked context yields "an unspecified value of the destination type", and ECMA-335's
    `conv.<to type>` (III.3.27) says the same of the IL. So the standard hands the decision
    to the implementation, and two implementations made different choices: Roslyn's constant
    folder answers `0`, and every .NET Core runtime since 3.0 saturates — a documented
    breaking change, where before 3.0 the result was platform-dependent. We follow the
    runtime, because the debuggee *is* a runtime. **Roslyn is not wrong here**; it picked a
    value for a case left open, and so did the CLR, and only one of them is executing the
    program under the debugger.
  * **`checked(x)` is refused** (1 case). *Our scope decision.* It must throw where the
    unchecked form wraps, and answering it as if it were unchecked would be a wrong answer
    dressed as a right one.

  **The rule those four teach, and it outlives M1b.** A question about the evaluator has one
  of three authorities and it is worth knowing which before reaching for an oracle.
  **Specified** — CIL semantics, C#'s binder rules, metadata layout — is settled by ECMA-335
  and the C# spec, cited chapter and verse, and does not move between runtimes.
  **Specified as unspecified**, as saturation is, is settled by the runtime, which makes the
  answer *versioned*: it belongs with a pinned source rather than in a memory.
  **Not specified at all** — an implementation's internals, such as a CoreLib body that turns
  out to be a JIT placeholder — is settled by the runtime's source, or by measurement where
  it is a fact about a running process rather than about code. `NEXT.md` resume item 6 is
  about holding the second and third of those, which today we do not.
  **What it deliberately will not answer.** A user-defined `operator +` is a *method call*,
  so it is M3's. `testStruct + 1` is the trap the corpus pins: `TestOperators3` defines
  `operator +(TestOperators3, int)` returning 555 **and** an implicit conversion to `int`
  returning 777, so an evaluator that reached for the conversion would answer 778 —
  plausible, and wrong. The fold hands anything whose operand is not a primitive straight
  back.

  **What it found in netcoredbg.** Two gaps, both recorded against `nc-sizeof` and
  `nc-evaluate`: **`sizeof(T)` is an `int` and netcoredbg reports a `uint`** (all 24, both
  spellings; the values agree and only the DAP `type` field differs), and **netcoredbg
  misses the implicit constant expression conversion** — `1u + 1` answered `long`, `1UL + 1`
  refused outright. Fifty more re-openings are the two arms giving the *same C# diagnostic
  word for word*, netcoredbg carrying the compiler's `error: ` prefix; hexdbg's wording came
  from matching Roslyn, not from copying netcoredbg, which is what makes that agreement mean
  something.

  **The wiring is ordered so that nothing a client already sees changes.** The Phase 1
  chain walk runs *first* and keeps returning live `ICorDebugValue`s; the fold gets a turn
  only when the chain refuses on shape. Reversing the two would turn every `int` local into
  a synthetic and lose its expansion — a large change disguised as a small one. And the
  decision to fall through is made on *shape*, never on the error kind: a well-formed chain
  that fails for its own reason ("The name 'x' does not exist in the current context") is
  also an `Error::Unsupported`, and falling through on the error would have replaced every
  one of those messages with the generic Phase 1 sentence.

  **A negative control is what made this real.** Giving `*` the same precedence as `+`
  passed the entire 1,222-expression suite corpus, because nothing in it mixes two
  arithmetic levels without parentheses. `tests/corpus/grammar.txt` was written to fix
  that, and it immediately found four bugs, three of them one cause: **`>>` must not be a
  token**, or `List<List<int>>` cannot close its type arguments. The lexer now emits two
  `Gt` and the parser rejoins them when they are adjacent, which is C#'s own rule from the
  other side. The fourth was `{{` in an interpolated string, where Roslyn's `ValueText`
  leaves the braces doubled and we decode them.
- **M2 — properties.** Getters interpreted; `x.Message`, `set.Count` on every layout,
  `Nullable<T>.HasValue`, `Span<T>.Length`. 347 entries, and the only one of M2-M4 that
  reaches *expansion* paths: an object that lists its properties next to its fields is
  203 entries on `System.Exception` alone.

- **M2a — the evaluator half of M2. Done, 2026-09-13.** A property named in an expression is
  answered by *interpreting its getter*. This is the first debuggee IL this engine has ever
  run. `cargo test` 154, from 145.

  **What makes it a milestone is what does not happen.** No func-eval, no allocation, no
  `.cctor` forced, no write. `DebuggeeMemory::call_out` -- the door to a real
  `ICorDebugEval` -- **refuses**, and names the method it would have had to run. So
  "reading this property had no effect on the debuggee" is a property of the code rather
  than a claim in a comment, and netcoredbg#238 (expanding an exception runs its lazy
  getters and changes the object being looked at) is unreachable here by construction.

  **Three pieces.** `crates/cil` learned to run a second body: `call` and `callvirt` push a
  real frame, the argument count comes from the callee's own `Body::arguments` rather than
  from a signature the interpreter parsed, and `Memory::virtual_target` is new because only
  the implementation can see a receiver's runtime type. `crates/engine/src/eval/memory.rs`
  is `cil::Memory` over `ICorDebug` -- fields, elements, statics, IL bodies
  (`GetILCode`/`GetCode`, plus the local count out of `GetLocalVarSigToken`'s blob), token
  resolution, virtual dispatch. `crates/engine/src/eval/getter.rs` finds the property and
  runs it, wired into all three lookup points the chain walk has.

  **The getter comes from the Property table, never from the name `get_X`.** The two agree
  for everything C# emits, which is exactly why taking the name would be relying on a
  convention instead of on metadata; an explicit interface implementation is
  `Ns.IFace.get_X`, and another language need not follow the convention at all.

  **The field is still tried first, and that ordering is load-bearing** the same way M1b's
  was. An auto-property's backing field *is* its storage, and reading it hands back a live
  `ICorDebugValue` that expands; interpreting `get_Amount` instead would answer the same
  number as a synthetic and silently cost the expansion. Only a member the value layer
  cannot reach -- a computed property -- reaches the getter.

  **Two things it refuses rather than guesses, both straight out of §8.** A generic type's
  getter is not run at all, because §8 question 2 says an instantiation is *required* and
  never defaulted, and a body run under the wrong one reads the wrong field offsets and
  answers confidently. And a `stfld` reached from interpreted code is refused outright, so
  §8 question 1's guarantee holds today by the write refusal rather than by the struct copy
  it describes; the copy arrives with `Value::Struct`, which M3 needs anyway.

  **What the diff found, and it is the interesting half.** `static_i_p_parent` and
  `static_i_p_child` -- constant getters -- now *agree* with netcoredbg, and their recorded
  `gap` entries went stale. `static_property_i2` does not, and lands exactly on §8
  question 3: it is `get { return static_field_i1 + 2; }`, and at that stop
  `static_field_i1` itself reads `0` on hexdbg against netcoredbg's `5`, under a note
  already 35 entries long. So hexdbg's `2` is `0 + 2` -- the getter's arithmetic is right
  and every input to it is the storage as the program has it, while netcoredbg's `7` is
  `5 + 2` reached by forcing the initializer first. **The property was never the
  disagreement**; M2a only moved an existing one a level deeper, and the fix is question
  3's `may_be_uninitialised`, not a change to the getter.

  **And one boundary that is a rule rather than a gap in coverage.** `Shapes.Person.Full`
  is `=> $"{First} {Last}"`, whose getter *builds* a string -- `ldstr`, two getter calls,
  `String.Concat`. Adding opcodes will never reach it, because `String.Concat` allocates a
  `System.String` in the debuggee and the interpreter does not allocate. The way out is an
  intrinsic: concatenate in our own process and answer a synthetic string, which is what
  the fold already does for `"test" + ""`. Recorded as a gap with that written down.

  **A defect of its own making, caught by the suite and worth keeping visible.** The first
  refusal for that property read `'Shapes.Person.Full' is not evaluated: LdStr(Token(1879048261))
  at IL_0006 is not implemented` -- a Rust `Debug` of a decoded instruction, in a user's
  watch window. That is the shape of failure `difftest/README.md` records as the worst one a
  debugger can hand an agent, and it was introduced *while building the thing whose whole
  argument is that its refusals are readable*. `Instr::mnemonic()` exists now, two tests pin
  it, and one of them asserts the `Debug` form is absent rather than asserting the mnemonic
  is present -- because the next such leak will be a different opcode.
- **M2b — properties at expansion paths. Done, 2026-09-13.** The larger half of M2: M2a
  changed what an *expression* answers and touched no tree, M2b puts a row on every object
  that has a property. `cargo test` 156. 37 of 37 green after **1,301 divergences triaged
  into thirteen classes**, which is what a milestone that moves every `namedVariables` in
  the corpus costs.

  **The trade it makes is the whole point, and `System.Exception` states it in one table.**
  Both arms now list the same eleven property rows. hexdbg answers six of them — `Message`,
  `HResult`, `InnerException`, `HelpLink`, `HasBeenThrown`, `SerializationWatsonBuckets` —
  by interpreting the IL, and agrees with netcoredbg on every one. It refuses the other
  five, by name, with the reason. netcoredbg answers all eleven by func-eval, and **its own
  capture shows what that cost**: `_source` holding `"VSCodeTestExceptionBreakpoint"`,
  `_data` holding a freshly allocated `ListDictionaryInternal`, `_exceptionMethod` holding a
  `RuntimeMethodInfo` — all three `null` on hexdbg, because they are null in the program.
  Expanding `Data` in netcoredbg's tree shows you the `head`/`version`/`count` of an object
  **that did not exist until the debugger asked**.

  **`Message` is the row worth understanding.** Its getter is `_message ?? <build a
  string>`. Interpreting it takes the branch the program itself would take, so the
  allocation on the far side of the `??` never happens. A func-eval cannot make that
  distinction, because it runs whatever the method does. That is the argument for an
  interpreter in a single row.

  **The refusals divide into a rule and unfinished work, and the row says which.** A getter
  that would *allocate* (`StackTrace` builds a string, `Data` news up a dictionary) can
  never be reached by adding opcodes — the answer is an intrinsic that builds the value in
  our own process, as the fold already does for `"test" + ""`. A getter that calls a method
  with *no IL* (`Data` reaches `Exception.IsImmutableAgileException`, an internal call) is a
  func-eval by definition. A getter using an opcode we have not built (`TargetSite` and
  `Source` open with `ldloca`) is ordinary unfinished work.

  **Auto-properties dedupe toward the field, and that decides the shape.** netcoredbg hides
  an auto-property's backing field and lists the property; hexdbg lists the field, which
  `display_field_name` already renames to the property's name, and lists only properties
  that have no field. The field row is a live `ICorDebugValue` that expands and that
  `setVariable` can write through; a row computed by running `get_X` is a synthetic that can
  do neither. Same members and same values; the order differs for a type that mixes them,
  and that is recorded as `expected` rather than chased.

  **The count walk reads no getter.** Which rows exist is a metadata question and only their
  values are not, so `namedVariables` stays honest without an expansion costing an
  interpretation of every property on the type just to produce a number.

  **Three defects, all found by the suite rather than by reading the code.**

  * **A `[DebuggerBrowsable(Never)]` property came back after being correctly hidden.** The
    field walk drops a `Never` auto-property's backing field — which leaves its name out of
    the "already shown" set — which then let the property walk list it. The attribute was
    honoured and the member appeared anyway. A computed `Never` property was never checked
    at all. `browsable::for_property` exists now.
  * **Two rows with the same name.** `MulticastDelegate` and `Delegate` both declare
    `HasSingleTarget`, so a delegate expanded with it twice and no way to tell which was
    which. The base one is qualified as `HasSingleTarget (System.Delegate)` now, the
    convention netcoredbg and Visual Studio share. Its *source* keeps the plain name,
    because `Name (System.Delegate)` is not a member path anything can follow.
  * **`cgt.un` on two object references is the CLR's `!=`** (III.4.3), which is what C#
    emits for every `x != null` on a reference type. Refusing it stopped four of
    `System.Exception`'s getters before they reached anything. Signed ordering of two
    references stays refused: the CLR defines none.

  **One thing deliberately not fixed, with the cause found.** hexdbg shows no `Static
  members` node on `System.Exception` where netcoredbg does, and the two members netcoredbg
  puts there — `EXCEPTION_COMPLUS` and `InnerExceptionPrefix` — are `const`. hexdbg skips
  `fdLiteral` because a const has no storage in the running program. Both readings are
  defensible, it is pre-existing rather than M2b's, and it is left as a decision for a
  person rather than settled inside another milestone.

- **M3 — method calls.** `ToString()`, overload resolution, implicit conversions, `static`
  methods through a type name including generic type names. 767 entries, the widest spread:
  five scenarios, and 261 of them carry generic arguments (`schofmy.retu<string>("abc")`),
  so the binder's generic inference is not a late refinement here. **Split in two the way
  M2 was**: M3a is the binder for non-generic calls, M3b is everything that needs an
  instantiation.

- **M3a — the binder, and the intrinsic boundary. Done, 2026-09-14.** A call is bound to a
  method by name and argument list, and run through the same interpreter M2 built.
  `cargo test` 165, from 156.

  **Most of the engine was already there, and the brief said so.** `cil` ran a nested body,
  dispatched a `callvirt`, and routed a method with no IL to `call_out`; `DebuggeeMemory`
  read fields, elements, statics and bodies. A method is a getter with arguments and the
  interpreter does not know the difference. What M3a adds is `binder.rs` — deciding *which*
  method — plus the four things that turned out to stand between the two.

  **The intrinsic story, decided before binding anything, because the brief said to.**
  `Memory::intrinsic` is asked before `Memory::method_body`, and either answers a call in
  our own process or declines. It is on the trait rather than in `cil` because recognising
  `System.String::Concat` is a metadata question; `Arena` declines everything, so an arena
  test still tests opcodes and not a shortcut. It is asked **after** virtual dispatch, which
  is what makes `varClass.ToString()` run the user's `override` and `test_this_t`'s bare
  `ToString()` reach `System.Object`'s.

  **It had to be there and not at `call_out`**: `String.Concat` and `Int32.ToString` both
  have perfectly good IL in CoreLib, so a hook hung off the no-IL path would never fire for
  either — and interpreting their bodies ends at an allocation and at an internal call
  respectively, which is to say at a func-eval. **The rule that keeps the list from becoming
  a second CoreLib** is in `eval/intrinsic.rs`: the result must be a pure function of values
  already in hand, fixed by the language or by a documented BCL contract that does not vary
  with program state. Three families are in, and what is deliberately out is listed with the
  reason — `int.Parse` and `string.Format` (culture), `DateTime.Now` (program state),
  `string.Equals` and every `Math.*` (reachable by interpreting real IL, so an intrinsic
  could only drift from the runtime).

  **`ToString()` is not the value column's rendering, and assuming it was would have been
  the plausible wrong answer.** `bool.ToString()` is `"True"` where the value column shows
  `true`; `char.ToString()` is `"c"` where the column shows `99 'c'`. `float` and `double`
  *do* agree, and for a stated reason rather than by luck: .NET Core 3.0 moved to the
  shortest round-tripping form, which is what `float_text` already produced.

  **`Value::Str` is what `ldstr` had been waiting for since M0.** The characters, never a
  reference: interning a `System.String` in the debuggee is an allocation. It is also what
  closes M2b's recorded boundary — `Shapes.Person.Full` is `$"{First} {Last}"`, whose getter
  ends at `String.Concat`, and it is **answered now**, with no allocation, exactly as M2b
  predicted the way out would look.

  **Cross-assembly `MemberRef` tokens resolve**, the first of the brief's three blockers.
  The match is by name and by *rendered* signature, not by signature bytes: a blob's tokens
  are scoped to the module holding it, so the referring module's bytes for `(string, string)`
  and the declaring module's bytes for the same parameters are different sequences naming
  the same types. Rendering both through `SigReader` puts them in the one vocabulary two
  modules share. The other two blockers — `MethodSpec`, and an `Instantiation` built from a
  receiver's `ICorDebugType` — are M3b, and each is refused by name.

  **Overload resolution, and the corpus was written to catch a binder that guesses.**
  `MethodCallTest3` declares `Calc2(int,int,int)`, `Calc2(int,int,float)` and
  `Calc2(float,float,float)`; `Program` declares `TestArrayArg(int[],int)` beside
  `TestArrayArg(test_array[],int)`. Every one is applicable to at least one call the suite
  asks, so picking the first applicable answers three of them wrongly and looks right.
  Applicability and betterness both go through `primitive::implicit_numeric_conversion`, the
  same table the fold uses, so the binder and the fold cannot drift apart.

  **Seven defects, and the suite found six of them.**

  * **A body in CoreLib that is a placeholder rather than a program.**
    `RuntimeHelpers.GetMethodTable(object)` is `return GetMethodTable(obj);` — the runtime
    replaces it when it compiles the method — and `Object.GetType()` reaches it. So the IL
    `ICorDebugFunction::GetILCode` hands us is **not the IL that runs**, and interpreting it
    recursed until the frame budget stopped it and reported only `ran out of call frames`.
    The budget did its job and its message named nothing. A call whose target is the frame's
    own method with the frame's own arguments is refused by name now: same method, same
    arguments, and nothing in between that could have changed anything, so it is exact
    rather than a heuristic. **This is a boundary on interpreting CoreLib at all**, not one
    method's quirk, and a `[DebuggerTypeProxy]` constructor or a LINQ body may well hit
    another.
  * **`this.Calc1()` was answered `15`, and C# forbids it** (CS0176: `Calc1` is static on
    `test_this_t`). netcoredbg refuses it and the first binder did not. The distinction the
    check needs is not "is there a receiver" but "did the user *write* one": a bare `Calc1()`
    inside an instance method has `this` to hand and is still a static call. `Receiver` has
    three cases for that reason, not two.
  * **A primitive receiver has no class to dispatch on.** `GetClass` on an `int`'s
    `ICorDebugType` fails with `CORDBG_E_CLASS_NOT_LOADED` — the runtime saying there is no
    such thing, not a transient failure — and `intToString.ToString()` is twelve of those in
    one scenario. A `string` is **not** one of these, though `primitive_of` reports it as a
    C# primitive: it is a real object with a real class, and routing it with the others cost
    `s.WordCount(...)` its "no such method" message.
  * **A base type is nearly always in another assembly.** Every user class extends
    `System.Object` through a TypeRef, and stopping the hierarchy walk at a non-TypeDef made
    `ToString()` report that a type "does not contain a definition for 'ToString'" — a false
    statement about a method every type has. `getter.rs`'s own walk still stops there; that
    is M2b's recorded behaviour and moving it re-opens entries, so it is left for a session
    where that re-triage is the task.
  * **A bare call resolves in the enclosing scopes, not just the frame's class.** An async
    method's frame belongs to `Program.<FuncAsync>d__6` and a lambda's to
    `Program.<>c__DisplayClass7_0` — compiler-generated types nested in the class the user
    wrote. Looking only at the frame's own class reported that `test_funct1()` does not
    exist, naming a type the user has never seen. `type_static` has walked those scopes for
    static *fields* since Phase 1.
  * **`Value::Str` put a Rust enum name in a watch window**: "reading a field of a Str on
    the stack is not implemented". That is M2a's defect from the other end — a `Debug` of a
    decoded instruction reached a user, and `Instr::mnemonic` was written because of it —
    reappearing in a type added by the milestone that recorded it. `ValueKind::describe`
    exists now, and its test asserts the `Debug` form is **absent** rather than that the
    readable form is present, because the next leak will be a different variant.
  * **"No overload for 'X' takes arguments of these types" is true and useless.** It is
    C#'s CS1503 now — "argument 1: cannot convert from 'int[]' to 'short[]'" — which names
    which argument failed and both types, where a reader cannot see the overload set.

  **And one distinction the corpus drew for us.** Which interpolated strings are answerable
  depends on what Roslyn *compiled* them to, and the hole types decide that.
  `Shapes.Person.Full` is `$"{First} {Last}"` — every hole is a `string`, so Roslyn emits
  `String.Concat(string, string, string)`, which the intrinsic answers with no allocation.
  `Point.ToString()` in `generics` is `$"({X},{Y})"` — the holes are `int`, so Roslyn emits
  a `DefaultInterpolatedStringHandler` held in a local and written through a managed
  pointer, which is §8 question 1's struct copy and is M3b. Two expressions that look
  identical in source, and the difference is not that interpolation is hard but which of two
  lowerings the compiler chose.

  **And one measurement worth keeping, because it is the milestone's argument from a new
  direction.** netcoredbg answers `TestVoidReturn()` — whose body is a `Console.WriteLine` —
  with "Expression has been evaluated and has no value". hexdbg refuses it, saying
  `System.Console` is not loaded in the debuggee, and **that sentence was checked rather
  than assumed**: at that stop the process has three modules, `System.Private.CoreLib`,
  `VSCodeTestEvaluate` and `System.Runtime`. So answering the watch expression means loading
  an assembly into the debuggee *and* writing to its stdout. netcoredbg#238 is a debugger
  mutating the object it was asked about; this is the same family one level further out.

  **And it evaluates a breakpoint condition the same way.** `nc-breakpoint` puts the
  condition `method_with_exc()` on a line breakpoint. netcoredbg runs the method, which
  constructs and throws, and then reports that the condition "must evaluate to a boolean
  operation, result type is System.Exception". hexdbg binds the call, interprets it, reaches
  `newobj` and refuses. Both arms fail the condition; only one allocates an object every
  time that line is reached.

  **The survey says what it was worth, and gives M3b its brief.** Re-run after the milestone
  as §9 item 1 requires, the M3 evaluator class went from **717 entries to 261** — M3a closed
  456 — and what is left is exactly the generic slice: 60 expressions, every one carrying
  type arguments or declared by a generic type. `stale` went from 32 to 324 and `renote` from
  2 to 166, which is the re-triage list this milestone created rather than a backlog it
  failed to clear.

  **What M3a hands to M3b, each refused by name in the engine today**: generic methods and
  methods on generic types (`MethodSpec`, and §8 question 2's instantiation); extension
  methods, refused with C#'s own CS1061 including its extension-method clause, because an
  extension method is a static method of some other class entirely and finding one is a scan
  of every `[Extension]` type in scope; a `decimal` argument or receiver, which is §8
  question 1's struct copy and arrives with `Value::Struct`; and a multi-dimensional array's
  `Get`, which is a `MemberRef` on a TypeSpec.

- **M3b — everything generic. Done, 2026-09-15.** §8 question 2's three sources of an
  instantiation are all built, and the `MethodSpec`, `TypeSpec` and TypeSpec-parented
  `MemberRef` tokens that carry one resolve under it. `cargo test` 171, from 166; the
  suite's numbers are in `difftest/README.md` under "Everything generic".

  **What it is, in the order a call goes through it.** `eval/instantiate.rs` turns a type
  into a live `ICorDebugType` from any of the three sources: the arguments the user wrote
  (`test2<MY>(my)`, `TestGeneric<int, string>.static_i1`, and
  `TestNested<int,string>.Nested<char,bool>.static_test1('a')`, whose nested type's
  parameter list is its enclosing type's followed by its own, so that is four), a metadata
  signature blob decoded against the running instantiation (`!0` and `!!0`), and a stopped
  frame's own arguments (`ICorDebugILFrame2::EnumerateTypeParameters`, cut at the class's
  arity). The receiver's own type needs nothing built — the runtime already substituted.
  The binder then works in two vocabularies: overload resolution in *names* — a parameter
  declared `T` on `TestGeneric<int, string>` is the string `int`, the one vocabulary an
  argument's described type and `CsType::name` share — and the interpreter in live types,
  handed over as `cil::Instantiation`. `Memory::resolve` takes the frame's instantiation,
  `Resolved::Instantiated` carries a callee's own, and `Memory::virtual_target` hands back
  the override's alongside the override, because `Box<int>.ToString()` runs under the
  *receiver's* arguments and the token that named `Object.ToString()` never carried them.
  Getters declared by a generic type run the same way, in an expression and as expansion
  rows, and a generic type name is a static prefix now.

  **Inference is the narrow kind, on purpose.** A method type parameter that *is* a
  parameter's whole type is bound to the argument's type; one that merely appears inside
  it (`IEnumerable<T>`) is not walked. So `lists.ElementAt(0)` refuses with C#'s CS0411
  wording rather than guessing `string` from a `List<string>` it has not looked inside.
  Nothing in the corpus needs more, and the guess would have been confident.

  **Two things learned about the runtime, both by measurement.** First, C# spells *every*
  member of a generic type as a `MemberRef` whose parent is a `TypeSpec`, its own members
  included — `ldfld !0 TestGeneric`2<!0, !1>::<p_i1>k__BackingField` from inside that
  type — so a plain `MethodDef` or `FieldDef` token never needs the caller's arguments and
  the interpreter now inherits none; M3a's "the instantiation is the caller's for now"
  would have been wrong the first time a generic body called a non-generic one. Second,
  `ICorDebugClass2::GetParameterizedType` is the only way the API offers to spell `int` as
  a type argument — `System.Int32`'s class, as a value type, over nothing, which is what
  netcoredbg does too — and a static read through a type built that way comes back typed
  `VALUETYPE` of that class rather than `I4`. The bytes are the same. `values::
  effective_element_type` recognises the primitive by its class, and
  `TestGeneric<int, string>.static_i1` reads `345` instead of `{int}`.

  **`Object.ToString()` on a generic type is answered now, and the reason M3a handed it
  back is the reason it is safe to.** M3a would not choose between ``CHILDOFMY`1[System.
  Int32]`` and this engine's `CHILDOFMY<int>`, and was right not to invent a third
  spelling. But the first is not an invention: it is `Type.ToString()`'s documented
  format, nesting joined with `+`, arity suffix kept, arguments in square brackets by
  their framework names — and a program calling `ToString()` on such an object gets
  exactly that string. `instantiate::runtime_type_string` produces it and nothing of the
  debugger's own, which is what puts it inside `eval/intrinsic.rs`'s rule. Answering with
  the debugger's rendering would have been the plausible wrong answer.

  **Extension methods are a scan now, and the scan finds them, and then the body refuses.**
  `s.WordCount()` binds to `CustomExtensions.StringExtension.WordCount(this string)` — the
  right overload of three, by the same resolution as any call, with the receiver as the
  first argument — and its body is `str.Split(new char[] {...}, ...).Length`, which reaches
  `newarr`. That is an allocation, and `newarr` is decoded now so the refusal says so in
  the words `newobj` uses, rather than "an opcode this interpreter does not implement",
  which would have said unfinished work where the rule is a line. The class moved from a
  sentence that was wrong about the language (no such method) to one that is right about
  the engine. C# scopes the scan by `using` directives, which a debugger does not have;
  every loaded module is in scope here.

  **`Array.Length` is an intrinsic**, the cheapest thing on M3b's list and the brief was
  right that it was. CoreLib's getter reaches `Unsafe.As<RawArrayData>`, a `MethodSpec`
  whose target has no IL; the length is a pure function of a value already in hand.
  `LongLength` and `GetLength(int)` are deliberately not, because nothing asks.

  **One reading the diff caught in the other direction.** `ttt.test3<char>('a', "string",
  'a')` is answered `'a'` and netcoredbg refuses it with `error: 0xADDR`. The first
  parameter is `T`, which is `int`, and `char` converts implicitly to `int` (§10.2.3), so
  the call is valid C# and hexdbg is right. The same shape as M3a's `this.Calc1()`, with
  the verdict the other way round — which is the argument for reading that direction every
  time rather than only when it is convenient.

  **`Value::Struct` is still not built, and that is a decision with a number attached.**
  The brief listed it as M3b's third piece. Measured against the corpus it closes one
  expression: `mcTest3.Calc1(1.0M)`, whose body is `d + 1` and reaches
  `Decimal.op_Addition`, whose own body is `DecCalc` over unsafe pointers — so the copy
  alone does not answer it, and a `decimal` arithmetic intrinsic would have to come with
  it. `point.ToString()` is the other candidate and does not close either way: its
  `DefaultInterpolatedStringHandler` allocates. The copy is still §8 question 1's answer
  and M4's `Span<T>` indexing will want it; it is deferred as its own item with the cost
  and the payoff written down, rather than done here for one row.

  **Two message defects fixed on the way.** "reading a field of a a string this
  evaluation built…" doubled its article, because `ValueKind::describe` supplies one; and
  `runtime_pin.py` said "this box has no 10.x" when `dotnet` was merely off PATH, which
  are different facts. Both change recorded values, both re-triaged.

  **Four wrong answers the suite found in the first M3b build, all fixed before triage,
  and the one that matters most was a write.** Two interpreter handles to the same object
  compared unequal, so `LinkedListNode<T>.Previous` — `this == list.head` — answered an
  object where the program has null; handles are keyed by object address now. A
  `Lazy<T>` row refused with `fe-prefixed (0xADDR)`, an unnamed opcode (`volatile.`, now
  stepped over, and every `FE`-prefixed opcode is named). A static read through a type the
  engine built rendered `{int}` (above). And **the session's new getter fallback for
  expanding a property row also served `setVariable`**, so a set on a get-only property
  row answered the getter's value instead of refusing — and a set through a value a getter
  *returned* would have written the field it happened to read, under the property's name.
  A write target is resolved as a field only now (`eval::evaluate_target`,
  `Session::resolve_target`), on both the tree and the expression path, and a property
  there is refused by what it is. §8 question 1's "an evaluation never writes back" was
  about the interpreter; this is the same rule one layer up.

  **The survey after.** M3 is 0, from 261; `stale` 320, `renote` 66; M1 420 and M4 688
  unchanged. 264 divergences on the hexdbg pairing, 20 classes, all 37 scenarios green.
  `nc-generic` agrees with netcoredbg on 103 of 143 expressions, and the other 40 are
  netcoredbg's `error: 0xADDR` against C#'s own diagnostics, plus two calls it refuses that
  are valid C#.
- **M3c — the struct copy. Built.** §8 question 1's answer, and the piece M4's indexers
  and M5's `Span<T>` both stand on. `Value::Struct { ty, fields }` is a **field map the
  interpreter owns**, not the struct's bytes: `initobj` on a `Nullable<T>` local needs the
  zero of a type that has no live instance anywhere, and ICorDebug hands out neither a size
  nor a layout for a bare type, so a map built from metadata is the only thing that answers
  both a copy read *and* a copy default. **The frames became an explicit stack**, which is
  the load-bearing change: a struct getter's `this` is a managed pointer into its *caller's*
  frame, and M3 ran each frame as a Rust recursion that could see no frame but its own, so
  the pointer was refused by name. `Interpreter::frames` keeps every live frame and a
  `ManagedPtr` carries the frame's serial number, so a read or a write through one finds the
  right frame from any depth — which is how `new int?(5)` constructs into the caller's
  temporary and how `ref entry.value` inside `Dictionary.FindValue` reaches the copy it was
  taken from and nothing else. The opcodes that make a value type work arrived with it:
  `initobj`, `newobj` on a struct's `.ctor` (a zeroed copy plus the constructor, **no
  allocation**), `ldobj`/`stobj`/`ldind`/`stind`, `ldflda`/`ldsflda`, `box`/`unbox`/
  `unbox.any` (a box we make, with no debuggee object behind it, for the `box !T; brtrue`
  null check generic code emits everywhere), `isinst`/`castclass`, `ldtoken`/`sizeof`,
  `constrained.` calls, `conv.ovf` and checked arithmetic (an `OverflowException`, a *throw*,
  not a refusal), `switch`, and an array index out of range as the `IndexOutOfRangeException`
  the program would have raised. A mislabelled one-byte opcode range was found and fixed on
  the way: `add.ovf` was decoded at the byte for `conv.ovf.i1`, which named the wrong opcode
  in a refusal — the exact failure a named refusal exists to prevent, and one no test caught
  because both were refused.

  **The engine feeds it real struct data and reads three BCL structs back.** `to_stack`
  builds a copy from a value's instance fields; `default_of`, `is_value_type`, `nullable_of`,
  `constructed_value_type`, `unbox`, `type_size`, `address_of`, `read_memory` and
  `virtual_target_of_type` are the new `Memory` questions, and an instance field is interned
  to one id so a `ldfld` into a copy finds it. Rendered: `System.Decimal` (a copy of its
  `_flags`/`_hi32`/`_lo64`, with an `op_Addition` family intrinsic beside it because
  `DecCalc` is unsafe pointer code with no IL), and a null `Nullable<T>`. A struct **with
  children** — a `KeyValuePair`, a `ref T` return — the getter now runs and returns, but a
  synthetic carries no expandable node, so it is a listed gap rather than a receiver
  refusal: progress the harness records as a re-noted class.

  **The payoff, measured, and why most of it is a gap.** `mcTest3.Calc1(1.0M)` computes
  `1.0`, not `2.0`, and the arithmetic is right: `d + 1` lowers to `d + decimal.One`, and
  `decimal.One` is a static whose `.cctor` has not run at that stop, so it reads as its
  actual storage, `0` — the same §8 question 3 gap as `static_property_i2`, one level in.
  (Closed 2026-10-19: `always` answers 2.0, `onRequest` offers it; §8 question 3, "Three
  bugs the always arm found".)
  `Delegate.Method`, `SortedSet.Min` and `LinkedListNode.ValueRef` all now *run* where M3b
  stopped at a struct receiver, and each reaches an allocation, a struct-with-children, or a
  byref the value layer cannot spell — every one a `gap` where netcoredbg func-evals. `point.
  ToString()` still does not close: its `DefaultInterpolatedStringHandler` allocates.
  **One safety property is load-bearing and was found the hard way:** interpreting the
  `Decimal(int,int,int,bool,byte)` constructor (`11.1M`) reaches deep CoreLib generic-math
  code that recursed the engine's value walk until the controller thread **overflowed its
  stack and aborted the process** — the one failure worse than a wrong answer. A depth guard
  on `to_stack`/`zero_of` (and the interpreter's pointer helpers) turns a runaway walk into a
  refusal, the value-walk analogue of §8 question 5's budget: a debugger must refuse, never
  crash. `cargo test` 182, from 171. **`Lazy<T>.Mode` closed** -- it renders `null` matching
  netcoredbg, once `zero_of` stopped treating `System.Int32` (a value type through
  `GetParameterizedType`) as a struct and recursing its `m_value`; five classes stay `gap`
  across `nc-evaluate`, `views` and `generics`.
- **M4 — indexers. Built 2026-09-18.** `cargo test` 189, from 186. The expression half is
  done and **every value it answers is corroborated by both oracles**: `simpleInt[i1 + i4]`,
  `twoDimInt[i1,i4]`, `indexAsString[1,1]`, `grid[1,2]`, `jagged[0][1]`, `list[999]`.
  `Link::Index` carries the argument *expressions*, a receiver that does not index by
  position goes to `get_Item` (`[DefaultMember]`-aware, so `string` reaches `get_Chars`), and
  `int[,]::Get` is a `Resolved::ArrayAccessor` rather than a method (II.14.2).
  **Interface dispatch is the half that was not on the list and turned out to gate the
  rest** — `override_on_type` walked the class chain only, so every implicit interface
  implementation was invisible. It is now a two-pass walk over `InterfaceImpl` and
  `MethodImpl`, matching signatures as C# names *under the instantiation*, which is what
  `rendered_params` was already built for. `is_assignable` answers a type test from the same
  table, and refuses when the walk was incomplete rather than answering a wrong `false`.
  **What is still open, each with a recorded class**: `dict["literal"]` (the comparer hashes
  a string this evaluation built, which has no address), `Dictionary<int,V>` (the default
  comparer's creation is an allocation), `Span<T>` (`RuntimeHelpers.GetMethodTable` is a
  placeholder the JIT rewrites), `SortedList` (an undiagnosed `E_INVALIDARG`), and the
  indexer *row* on an expansion — deliberately not built, because both oracles produce that
  row's value by func-evalling `get_Item` with no argument and showing the
  `TargetParameterCountException` that comes back.
- **M5 — lambdas and LINQ.** The gate. Delegates as AST closures; `invoke_delegate`.
  **The lambda half is built, 2026-09-19**: `list.Find(v => v > 990)` answers 991 with the
  debuggee executing nothing, and sharpdbg -- which gets the same answer by loading a
  compiled assembly into the target process -- corroborates all four `List<T>` predicate
  methods value for value. `cargo test` 197.
  **The LINQ half is built as far as it goes, and it ends at a JIT placeholder.** `corpus/Linq`
  loads `System.Linq.dll` (without a program that uses LINQ nothing resolves at all), the binder
  gained interfaces in the assignable set, inference through a constructed type and two overload
  rules, and `Last`, `ElementAt` and `Count()` answer. The eager operators open with
  `TryGetSpan` and bottom out in `RuntimeHelpers.GetMethodTable`, which the JIT rewrites and
  which there is nothing to interpret — so refusing is correct, and **which CoreLib fast path an
  operator takes, not lambdas or allocation, is what decides whether it is interpretable**.
  **Designed 2026-09-19 from a measured baseline; the brief is `NEXT.md` item 15 and this
  bullet is its summary.** The lambda half is four pieces — `Resolved::DelegateInvoke` (the
  precedent is `ArrayAccessor`: a token that is an operation, not a body), a `Value` for a
  lambda of ours (the licence `Value::Str` and `Value::Boxed` already hold), `invoke_delegate`
  binding parameters and evaluating the body, and parameter types taken from the target
  delegate's `Invoke` signature, which is §8 question 2's one deferred clause. It lands on
  `List<T>.Find`, `FindIndex`, `Exists` and `TrueForAll`, whose bodies are plain loops with no
  allocation and no try/finally, and **sharpdbg answers all four today**, so the half is
  differentially checkable the day it is written. The LINQ half is gated on three things the
  probe found, in this order: a corpus project that *uses* LINQ (otherwise `System.Linq.dll` is
  never loaded and there is nothing to resolve), `leave`/`endfinally` (C# lowers every `foreach`
  to try/finally, and `list.BinarySearch(500)` already dies on `leave`), and fixing
  `Value::Boxed`'s value semantics, because a boxed `List<T>.Enumerator` is mutable and `dup`
  deep-clones it. Eager operators (`Any`, `All`, `Count`, `First`, `Sum`, …) allocate nothing and
  come first; the lazy ones (`Where`, `Select`, `ToList`) allocate an iterator and refuse, naming
  the type they would have had to build. **The evaluator-owned heap that would close those is
  deliberately not part of M5** — it is the largest change to the value model since M0 and wants
  its own §8 question.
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

**The first seven were answered 2026-09-12, during M0; the eighth was added and answered 2026-09-19, when M5's LINQ half made the question concrete.** The tenth, func-eval's second slice, was added 2026-10-19 with question 3's first slice built. They are kept in place with their answers
rather than deleted: each records what was decided and, where it mattered, what was measured
to decide it. Question 4 is the one that changed under measurement, after the reply to
netcoredbg#239.

1. **Value types by value. Answered: the copy lives on our stack and is never written
   back.** A struct on the evaluation stack is `Value::Struct { ty, bytes }` — the bytes as
   the debuggee had them, held by us. A getter on a struct local is a `call` whose `this` is
   a managed pointer to *that copy*, so a mutating getter mutates our bytes and the debuggee
   never sees it. That is not a compromise, it is the behaviour we want: it makes
   netcoredbg#238 impossible for struct receivers by construction. An evaluation never
   writes back, ever. Writing is `setVariable`/`setExpression`, which goes through
   `values.rs`'s own `Source` paths and re-fetches, and has nothing to do with the interpreter.
   **As built (M3c, corrected on review 2026-09-15):** the copy is what the IL itself
   builds or loads — `ldloc`, `ldelem`, `initobj`, a struct `newobj` — and it is a field map,
   `Value::Struct { ty, fields }`, not bytes. A struct *receiver* handed in by the engine
   (`getter.rs`, `binder.rs`) is not copied: it enters as `Value::Obj` over the debuggee's
   own value, its `ldfld` reads through `Memory::read_field`, and a mutating getter's `stfld`
   is **refused** by `write_field`. So the guarantee above holds for a receiver by refusal,
   not by a copy, and the paragraph's "mutates our bytes" describes only the IL-built case.
   Either is acceptable under the rule; copying the receiver on entry would turn that refusal
   into a run, and is the change to make if a corpus row ever needs it. (One side effect of
   the handle: `return this` in a struct method, `ldarg.0; ldobj T`, fails with a bad-IL
   message for valid IL.)
2. **Generic instantiation. Answered: three sources, in that order, and a refusal rather
   than a guess.** (a) The receiver's own `ICorDebugType` gives the class instantiation —
   that is how Phase 1 already names generic frames. (b) Explicit type arguments in the
   expression: the AST carries `type_args` on `Ident` and `Member`, so `ichofmy.retu<int>(15)`
   arrives with its `U` already written, and the ported corpus asks for that spelling across
   60 expressions. (c) Inference, for the spelling the corpus also asks —
   `ichofmy.rett(15)` against `public T rett(T arg)` — by C#'s method type inference,
   restricted to what the corpus needs: exact and lower-bound inference from argument types,
   no lambdas until M5 — **and M5's design says where a lambda's parameter types come from instead: the target delegate's `Invoke` signature, with a refusal that names the candidates where more than one overload takes a different delegate type** (`NEXT.md` item 15). `Instantiation` is *required*, never defaulted to `object`: an
   interpreter running a generic body under the wrong instantiation reads the wrong field
   offsets and answers confidently. Where inference does not settle, the evaluator refuses
   and names the method and the argument it could not infer from.
3. **Static constructors. Answered: read the storage, never run the initializer, and do not
   claim to know which zero this is.** The recorded 35-entry class, re-read in full before
   deciding. Both oracles answer what the source says (`5`, `253`, `301`) by *forcing* the
   `.cctor`: `ICorDebugEval2::NewParameterizedObjectNoConstructor` to make the runtime run
   it, then a func-eval of `GC.SuppressFinalize` so the finalizer the corpus plants as a trap
   never fires. That is user code run, and objects allocated, as a side effect of looking at
   a value — the thing this engine exists not to do. So we do not do it.

   The harder half is that **we cannot detect the case**: nothing in ICorDebug distinguishes
   a static that reads zero because its initializer has not run from one that reads zero
   because it is zero. So the rule is in three parts. Where the runtime has not loaded the
   type at all, the read already refuses and names the reason, and that stays. Where the type
   is loaded, we answer the raw storage, because that is a true statement about the program
   *as it is*, where the oracles' `5` is a true statement about a program the debugger
   modified. And where metadata says the type declares a `.cctor` **and** the value reads as
   the type's default, the engine API carries `may_be_uninitialised` beside the value, so the
   Phase 4 agent surface can say so even though DAP's `evaluate` response has nowhere to put
   it. The `gap` verdict on the class stays — a reader does expect `5` — but its note becomes
   a decision rather than an omission.

   **Measured 2026-10-04 by the user: Visual Studio 2022 runs the initializer too.** On
   .NET 9, a breakpoint at the top of `Main` and a watch on `Probe.Answer`, where `Probe` has
   an explicit static constructor (so no `beforefieldinit`: the initializer cannot have run
   early) and `Answer = Compute()` prints: adding the watch printed "Probe initializer ran"
   to the program's console and showed `42`. So every other debugger -- Visual Studio,
   netcoredbg, sharpdbg -- forces the type initializer to show a static, and hexdbg is the
   one that does not; the rule above is now a deliberate difference from Microsoft's own
   debugger, not a match for it. (A 2014 report that Visual Studio does *not* trigger static
   initialization was about .NET Framework, and a `.NET Framework 4.8` watch on
   `TimeSpan.Zero` showing `00:00:00` decided nothing: `new TimeSpan(0)` is all zero bytes,
   the same as storage never initialised.) The rule stands for now. Whether to change it is
   the func-eval question -- refuse, simulate the initializer inside hexdbg without writing
   to the debuggee, or run it as the others do, possibly only on an explicit request the way
   Visual Studio's refresh icon runs an evaluation it would not run implicitly -- and it is
   the user's, not yet taken. What changed the same day is the refusal's first clause: the
   two walks that read a named static directly now say what was asked and which static
   failed (`'TimeSpan.MaxValue' is not evaluated: reading the static 'System.TimeSpan.
   MaxValue' failed: ...`), which the interpreter's reads always did.

   **Decided 2026-10-19 by the user: the func-eval question is answered by configuration,
   defaulting to "run on request".** Both halves, a type's static initializer *and*
   property getters and method calls the interpreter cannot do, may be run in the debuggee,
   and a setting chooses when, the way Visual Studio's Tools > Options does
   ("Enable property evaluation and other implicit function calls"). The setting lives in a
   file, not only in code. The default is *on request*: an implicit evaluation (Locals,
   hover, a watch being re-read) still never runs program code, and the user asks for it
   explicitly. The rule above, reading the storage and never running the initializer
   implicitly, stays the default behaviour; it stops being the only one.

   **Agreed by the user the same day, all four parts:** three modes, `never` / `onRequest`
   (default) / `always`; a launch-configuration attribute that overrides a per-user settings
   file that overrides the default, so VS Code users set it in `launch.json` and the agent
   surface without one still has a file. "On request" in DAP is
   `VariablePresentationHint.lazy`, the protocol's own form of Visual Studio's refresh icon:
   the value that needs a func-eval is shown as a lazy node, and the client's `variables`
   request on it, which VS Code sends when the user clicks, is the request. Whether a
   Debug Console `evaluate` (context `repl`, typed by the user) is a request: yes. Any mode but `never` needs an evaluation timeout and `ICorDebugEval::
   Abort`, because a func-eval runs with every other thread frozen and can deadlock on a
   lock one of them holds. The harness has to say which mode an arm ran in: the oracles
   always func-eval, so hexdbg in `always` is what is diffed against them, and the default
   mode is a separate, smaller check that nothing runs implicitly.

   **Built 2026-10-19 (linux-x64 container), the first slice: the setting, the func-eval
   primitive, and the static initializer as its first consumer.** Getters and calls are
   question 10 below (its steps 1 and 2 built the same evening).

   *The setting* (`engine/src/settings.rs`): `funcEval` = `never` | `onRequest` | `always`
   and `funcEvalTimeoutMs` (default 5000, netcoredbg's and Visual Studio's
   `NormalEvalTimeout`; 1 to 600000), the same two keys in a `launch`/`attach`
   configuration and in the per-user file, each key resolved on its own: configuration,
   then file, then default. The file is `$HEXDBG_SETTINGS` when set, else
   `%APPDATA%\hexdbg\settings.json` on Windows and `$XDG_CONFIG_HOME/hexdbg/settings.json`
   or `~/.config/hexdbg/settings.json` on every Unix, macOS included. An unknown mode, a
   file that is not JSON, or a key the file should not have is the launch's error, naming
   where it came from. `Request::FuncEvalSettings` answers the resolved setting with each
   value's source (`SettingSource::Launch` / `File(path)` / `Default`): the agent surface's
   way to read it. `EvalContext` carries DAP's `evaluate` context into the engine; only
   `repl` is a request.

   *The primitive* (`session.rs`, `Controller::func_eval`): `CreateEval` on the evaluating
   frame's thread, the eval loaded by the caller, every other thread frozen
   (`SetAllThreadsDebugState(THREAD_SUSPEND, thread)`), `Continue` through `continue_on`,
   and the controller pumps its own channel until `EvalComplete`/`EvalException` for that
   eval -- the same thread and the same guard as every other `Continue`, which is question
   6's rule kept. During the eval a stop on the evaluating thread (breakpoint,
   `Debugger.Break`, step, exception) is skipped, as both oracles skip it; any other event
   gets the session's ordinary bookkeeping, a stop on another thread is held as a deferred
   stop, output is relayed, a request waits. Afterwards every walked frame is re-walked
   under the same `frameId` (an `ICorDebugFrame` is neutered by the `Continue`) and the
   value table's frames with them; `$returnValue` is re-read. At the timeout: `Stop`, every
   thread back to `THREAD_RUN`, `Abort`, `Continue`; two seconds later `RudeAbort`; three
   more and the eval is declared lost, the process stopped, and the answer says so.

   *The consumer.* The two functions every static read goes through
   (`values::static_field_value`, `static_of_class`) note, into a watch the session opens
   around a request (`funceval.rs`), the type of a read that failed with one of the three
   HRESULTs (`Missing`) or that read its default (`Default`). Evaluation is side-effect
   free, so the session runs the noted initializers and simply asks again (at most four
   rounds; each type at most once per session; a type whose initializer failed answers
   that failure at every later read). The initializer is run the oracles' way:
   `ICorDebugEval2::NewParameterizedObjectNoConstructor` (the runtime's half calls
   `CheckRunClassInitThrowing` before it allocates), then `GC.SuppressFinalize` on the
   object, then the handle disposed. `never` is the engine before the setting, byte for
   byte: no watch is consulted and the refusals keep their sentences. `onRequest` offers:
   a refused static, a static that reads as the default of a type with a `.cctor` the
   session has not run, and a property row whose interpreted getter reached a refused
   static (`$exception.Message` reaching `System.SR`), become a lazy row in the tree or a
   lazy `evaluate` result
   (`presentationHint.lazy`, text `<not read: this static may need the type initializer of
   'T' to run first; expand to run it>` or `<reads 0, but the type initializer of 'T' may not
   have run yet; expand to run it>`); `variables` on it runs the initializer and answers one
   child, and a `repl` evaluate runs it directly. ~~A default read deep inside a CoreLib body
   is not offered: only the chain's own root is that value's doubt.~~ Overturned the same
   evening: a default read at any depth is offered where its type shows no other evidence of
   having been initialised (below, "Three bugs the always arm found"). `always` runs every
   noted initializer, `Default` ones included where the type declares a `.cctor`. Breakpoint
   conditions and logpoints never run one, in any mode (no watch is open there); see
   question 10.

   **Measured on this box (linux-x64, .NET 10.0.13), `tests/funceval*.rs`, `corpus/FuncEval`:**
   - *Other threads.* Frozen, a worker counting once a millisecond read 1 before and 1 after
     a 300 ms initializer; with the freeze turned off (`HEXDBG_FUNCEVAL_OTHER_THREADS=run`,
     a diagnostic, not a setting) 2 before and 269 after. So on this runtime the other
     threads do not run during an evaluation *because the debugger freezes them*, not by
     themselves: `Continue` releases every thread whose debug state is `THREAD_RUN`. The
     decision's sentence "a func-eval runs with every other thread frozen" describes the
     engine's choice, not the runtime's default.
   - *Abort.* `Abort` is `Thread::UserAbort(TA_Safe)` (`Debugger::FuncEvalAbort`), and a
     safe abort is deferred while the thread runs a class constructor: an initializer in a
     `Thread.Sleep` loop and one in a pure arithmetic loop both outlived a successful
     `Abort` by the full two seconds, and both ended within about a second of `RudeAbort`
     (4.0 s from the request with a 1000 ms timeout). The aborted eval completes with
     `EvalComplete` and `GetResult` = `0x00131319` (`CORDBG_S_FUNC_EVAL_ABORTED` on this
     runtime; a `void` call's is `0x00131316`). netcoredbg escalates to `RudeAbort` only when
     `Abort` *fails*, so a stuck initializer is past its reach. A rude abort inside a
     `.cctor` leaves the type's initialization failed for the life of the program; the
     refusal says the program may be left in a state it would not otherwise reach.
   - *Nested stops.* A breakpoint inside an initializer the debugger runs is skipped (one
     `Breakpoint` callback continued), and does not fire later, since the initializer has
     run; an initializer that throws arrives as one `Exception` and three `Exception2`
     callbacks, all skipped, then `EvalException` with the `TypeInitializationException`.
   - *Which reading a platform gives.* On this box a type the program never names reads
     its default (`Throws`) or is refused (`Probe`, `TimeSpan` with `CLASS_NOT_LOADED`);
     `Later`, named by `Main`, reads 0; `Holder`, `beforefieldinit` with an instance at the
     stop, reads null. `onRequest` offers all of them, so a user sees the offer whichever
     reading the runtime gives.
   - *`IntPtr.Zero`.* Windows' reading of its `STATIC_VAR_NOT_AVAILABLE` (`values::static_read_error`:
     storage "the runtime never allocates") is, on this box, storage not allocated *until
     the type's class initialization runs*: after the debugger's eval on `System.IntPtr`
     (which has no `.cctor`) `IntPtr.Zero` reads 0. So offering it is not an empty promise.

   **The harness, the same day:** the whole suite on this engine, the hexdbg arm in
   `onRequest` (now sent explicitly and recorded in each dump's `_meta.json`): 34 of 41
   green unchanged; 110 rows moved in six scenarios, four classes -- the lazy `evaluate`
   offer for a refused static (66: `comparer`, `nc-evalarraysindexers`, `nc-evaluate`),
   the lazy offer of the default-reading doubt (18, `nc-evaluate`'s 5/3/253 rows), the
   lazy property row (22: `nc-evaluate`'s delegate `Target`, both exception-breakpoint
   scenarios' `$exception.Message`), all `expected` as this mode's specified behaviour;
   and `usings`' `TimeSpan.MaxValue.Ticks` (4), a `gap` on netcoredbg, which cannot
   resolve the name. The seventh, `nc-nojmcasyncstepping`, is netcoredbg against sharpdbg
   only and not this change. The diffing against the oracles of what `always` answers is
   the next harness item: a second hexdbg arm.

   **Three bugs the always arm found, fixed 2026-10-19 (evening), each as its class.**
   The `hexdbg-always/net10.0` arm (difftest/README.md) showed three rows where running the
   oracles' initializers still did not give the oracles' answers. None was the mode's fault.
   - *`decimal.One` was never initialised -- the class: a value computed from a static in
     this question's doubt answered silently.* `d + 1` lowers to `decimal.op_Addition(d,
     decimal.One)`, and C#'s `const decimal` is a `static readonly` the `.cctor` of
     `System.Decimal` fills (`[DecimalConstant]` on the field). Reading the attribute as a
     constant was considered and not done: it would answer `decimal.One` and nothing else,
     where the cause was general. **A non-primitive struct static (not at an RVA, not a
     thread static) arrives from `GetStaticFieldValue` as a reference to its box**,
     `ELEMENT_TYPE_CLASS` (`debug/di/rsclass.cpp`, `CordbClass::GetStaticFieldValue2`,
     `fIsBoxed`), and `values::reads_as_default` judged the reference -- which exists before
     the initializer has run -- so the zero bytes behind it were never noted: no initializer
     under `always`, no offer under `onRequest`. Measured: element type 18, exact type 17,
     sixteen zero bytes. It now reads the box when the reference's exact type is a value
     type. Fixing that alone left `onRequest` answering `mcTest3.Calc1(1.0M)` 1.0 in a
     watch, because only the chain's root was doubted, and only on the Phase 1 walk: so
     `static_property_i2` (2 where the oracles say 7 and 6), `this_static_i` (0 for 3, a
     static through `this`) and `nested_static_i` (0 for 253, a bare identifier) were
     silently wrong too. **The rule now: a doubt noted at any depth makes the answer an
     offer**, with what it reads (`<reads 1.0, but the type initializer of 'decimal' may not
     have run yet; expand to run it>`), in `evaluate` and on a property row; and a refusal
     *grown by* the root's doubt (the item-11 null-reference sentence, `str[2]` on a `str`
     that reads null) is offered like a refused static. A refusal for any other reason
     stays one. To keep deep reads honest, a `Default` note counts only where the type
     shows no non-default static (`funceval::initialised_by_evidence`: program code that
     touches a static runs the initializer first, so one non-default static proves it has
     run); the first draft without it offered `people.Exists(p => p.Name.StartsWith(...))`
     because `GlobalizationMode.Settings.Invariant` read `false`. `always` skips running such
     types too. The item-11 sentence's last clause is now the mode's: under `never` it is
     unchanged, otherwise it says the default is the program's own.
   - *`dictsi[str[2]]` threw `IndexOutOfRangeException` -- the class: integer widening.*
     Not `str` being null (the initializer had run and `str[2]` read `"two"`). `conv.u8`,
     `conv.u` and `conv.r.un` sign-extended an `int32`; ECMA-335 Table III.8 has them
     zero-extend / read it unsigned. `Dictionary` computes its bucket with
     `HashHelpers.FastMod(uint hashCode, ...)` over `ulong`s, so every key whose
     non-randomized hash has bit 31 set landed outside the bucket array or on the wrong
     chain: "two" (0x956f05bb), "five", "six" of `nc-evalarraysindexers`' keys, exactly the
     ones that failed. Fixed in `cil::interp::convert`, with a float in `[2^63, 2^64)` no
     longer saturating under `conv.u8` and `conv.r4` of an integer rounded once.
   - *`dictsi[str[2 + 2]]` refused as "a string this evaluation built" -- the class: a live
     value's provenance lost on the way to a call.* `2 + 2` sends the read through the
     binder, whose argument path read the live result as a C# primitive -- for a string, its
     text, rebuilt as the evaluation's own -- and the indexer's hashing refuses to take the
     address of a built string's characters. `binder::argument` keeps a live string or
     object live; a value-type primitive is still passed computed. `dictsi[str[2 + 2]]`
     answers 4; `slist[str[2 + 2]]` is now refused for its true reason, the culture's
     `CompareString`, a call the second slice would make.

   `tests/funceval_found.rs` holds all three at the harness's own stops in the ported
   corpora (four tests, all failing before), and `cil`'s
   `widening_an_int32_follows_the_targets_sign` runs `FastMod` as Roslyn emits it.

   **Built 2026-09-18 (item 11), and the flag was the smaller half.** `Variable` carries
   `may_be_uninitialised`, set on an evaluated expression and on every static row in the
   variables tree, from `values::uninitialised_static`: a `.cctor` in the declaring type's
   metadata, and storage that reads as null or as all-zero bytes. The half that a reader
   actually sees is the *refusal*. A static that reads as null is very often indexed or
   dereferenced next, and until this the answer was a bare "Object reference not set to an
   instance of an object." — the value is right, and the sentence says nothing about why the
   reference is null. Both chain walks (`eval/mod.rs` for `str[2]`, `eval/binder.rs` for
   `str[2 + 2]`, which is the same read on the other side of the operator) now keep the
   origin of the *root* value and grow that one message into a sentence that names the
   static, names its declaring type, and states both readings without choosing between them.
   It is dropped as soon as a step replaces the value: a field of an uninitialised static's
   object is a different value, and only the first step can be refused for the root's sake.
   35 rows in `nc-evalarraysindexers` re-opened on the new message and were re-triaged as one
   class; the verdict is still `gap`, because a reader does expect the element.
4. **Exceptions inside interpreted code. Answered 2026-09-12, and the upstream reply to
   netcoredbg#239 is why the first answer was wrong.** What stood here was "a thrown
   exception is a failed `evaluate`, never `success: true` with the exception as the value".
   netcoredbg's maintainer answered #239 with vsdbg's wire output, and vsdbg does return
   `success: true`. Measured, all four:

   | | the response to an expression that throws |
   |---|---|
   | vsdbg | `success: true`, result `'Bcd(5,6)' threw an exception of type 'System.Exception'`, type `int {System.Exception}`, `presentationHint.attributes: ["failedEvaluation"]`, and a `variablesReference` so it expands |
   | sharpdbg | `success: true`, result `error: Evaluation threw System.IndexOutOfRangeException`, `presentationHint.attributes: ["failedEvaluation"]` |
   | netcoredbg | `success: true`, result `{System.IndexOutOfRangeException}`, type `System.IndexOutOfRangeException`, `variablesReference` set — and **no `presentationHint` field at all** |
   | hexdbg until 2026-10-25 | `success: false` with a message |
   | hexdbg since 2026-10-25 | `success: true`, result `'Probes.FiveAsLong' threw an exception of type 'System.InvalidCastException'`, type `System.InvalidCastException`, `presentationHint.attributes: ["failedEvaluation"]`, and a `variablesReference` where the program holds the exception (built; see below) |
   | hexdbg since 2026-10-31 | the same, typed as vsdbg types it -- `long {System.InvalidCastException}` -- with `namedVariables` on the reference, and the exception made in the program where an interpretation threw it and a call is allowed (the user's decisions (b), (f), (g); "Built 2026-10-31", below) |

   The netcoredbg and sharpdbg rows are read off the raw DAP wire
   (`DIFFTEST_DAP_LOG`, `nc-evalarraysindexers`, 2026-09-12), not off a difftest capture,
   because the capture does not record `presentationHint` and the claim is *about*
   `presentationHint`. netcoredbg turns out to be **one field away**: it already hands back
   the exception object expandably, it simply never says the evaluation failed.

   So `success: true` is not the defect, and #239's headline was too strong: three of the
   four say the evaluation threw and netcoredbg is the one that does not, which is what that
   issue's own last paragraph asked for. **The rule for our engine: a refusal and a throw are
   different answers, and Phase 1 conflates them.** A *refusal* — we will not or cannot
   evaluate that — stays `success: false` with a message saying why, the recorded strength
   that netcoredbg#240 is the counter-example to. A *throw* — we evaluated and the debuggee
   raised — follows vsdbg: `success: true`, a result naming the expression and the exception
   type, `presentationHint.attributes: ["failedEvaluation"]`, and the exception object behind
   a `variablesReference` so it can be opened and read. The two cannot be merged: DAP carries
   no body on a failed response, so answering `false` is choosing to throw the exception
   away. `sinull[0]` is today's evidence that we get this wrong already — a real
   `NullReferenceException` from a real read, reported as though we had declined.

   **Applied to the interpreter 2026-09-17 (item 8a).** M3c's opcodes threw and the older
   ones refused, so which answer one event got depended on which opcode reached it: `ldind`,
   `stind`, `ldobj`, `stobj`, `unbox` and `unbox.any` threw `NullReferenceException` where
   `ldfld`, `stfld`, `ldflda`, `ldlen`, `ldelem` and `callvirt` refused, `element_at`
   refused a null array and threw on a bad index, and division by zero refused while
   `int.MinValue / -1` wrapped silently to `MinValue`. Now: **a dereference of null, a
   division by zero, and `MinValue / -1` are all throws**
   (`NullReferenceException`, `DivideByZeroException`, `ArithmeticException` -- since
   2026-10-31 `OverflowException`, the runtime's own, below), because in
   every one of them the program did the thing and the runtime would have raised. A refusal
   stays what it was: we will not (section 8 question 1's `stfld`) or cannot (an opcode not
   built, a budget) — a statement about this evaluator, never about the program. The one
   edge deliberately left a refusal is a null the *engine* hands in as a receiver, where
   nothing was executed; there is no such path today, and `Interpreter::null_reference`
   carries that note so adding one is a decision rather than a default.

   **What this does not change yet is the response shape** (built 2026-10-25, below). A throw still reaches the client
   as `success: false` with a message — now "the getter threw System.NullReferenceException"
   rather than "reading a field of a null reference", which is the truer sentence but the
   same DAP shape. The vsdbg-shaped answer this question settles on (`success: true`, the
   exception behind a `variablesReference`, `presentationHint.attributes:
   ["failedEvaluation"]`) is a protocol-layer change and its own item: the interpreter now
   classifies correctly, so that item has something correct to render.

   **Measured 2026-09-18, and the corpus row for it is `Probes.FiveAsLong` in `basics`.**
   `(long)(object)5` is an inexact unbox, so III.4.32 says it raises, and **all four
   implementations agree that it does** — which is item 8a's exactness fix corroborated by
   two independent oracles rather than by our own test. What they do not agree on is the
   shape, and hexdbg is the outlier in the direction this question already called wrong:
   netcoredbg answers `success: true` with `result '{System.InvalidCastException}'` and
   `type 'System.InvalidCastException'`; sharpdbg answers `success: true` with
   `'error: Evaluation threw System.InvalidCastException'`; vsdbg answers `success: true`
   with the `failedEvaluation` hint; **hexdbg answers `success: false`**, its refusal shape,
   for a throw. So the rule is settled, the interpreter honours it, the surface does not, and
   there is now a fingerprinted `gap` entry in `scenarios/adjudications/basics.json` that
   re-opens the moment the surface changes. Nothing else in the corpus reaches a throw
   through the interpreter, which is why this row had to be written to see it at all.

   **Built 2026-10-25 (linux-x64): the surface answers a throw as a throw.** A throw is now a
   typed outcome, `engine::Error::Thrown { type_name, sentence, exception }`, from every
   place one is born, and the DAP layer chooses the shape from it (`Variable::thrown`),
   never from a message's text. The places: the interpreter's `ExecError::Thrown` at its two
   entry points (`getter::interpret` -- getters, `ToString`, display members -- and
   `binder::run_call` -- calls and indexers), which includes a call made in the program that
   threw and was thrown on at the call; the engine's own reads that the program's code would
   have raised on -- a member, an element or a call's receiver through a null, an element
   past an array's end (`IndexOutOfRangeException`) or past a `List<T>`'s count
   (`ArgumentOutOfRangeException`, both oracles' answer for `lists[5]`); and a division by
   zero or a decimal overflow in the fold. `Display` is the sentence the refusal shape
   carried, so every surface that renders an error inline reads as it did. What each
   surface answers:

   - **`evaluate`** (watch, hover, repl): `success: true`, result `'<expr>' threw an exception
     of type '<T>'` with the expression as the user wrote it, type `<T>`,
     `presentationHint.attributes: ["failedEvaluation"]`. `variablesReference` opens the
     exception where the program holds one (a call made in the program threw it): a new
     path, `Source::Exception`, read again by evaluating the expression again through the
     request's replay, as every other path is read again. An exception the interpreter or
     the engine raised itself was never allocated in the program, so it has no object and
     the reference is 0; making one would be an allocation and a constructor call nobody
     asked for. **Since 2026-10-31** (the user's decision (g)) an exception an
     *interpretation* threw is made in the program where a call into it is allowed, so the
     reference opens to it; under `never` and wherever no call is allowed, the reference is
     still 0 ("Built 2026-10-31", below). **A setting since 2026-11-01**:
     `funcEvalMakeExceptions: false` makes none anywhere (CONFIGURATION.md, "Preference
     settings"; default true, the decision).
   - **An offer stays an offer.** Under `onRequest` an implicit read a call or an
     initializer away is still the lazy node, whatever the call would do: the throw arm
     comes after the offer arms. **Taking the offer** (its `variables` request) is the
     request, and what it ran threw is that request's answer, in the same shape, as the
     one child.
   - **`setExpression` / `setVariable` read-back**: the write was made; a read-back that
     throws is answered as a throw (with the hint on `setExpression`, whose DAP response has
     one; `setVariable`'s has no hint field). A setter that throws still refuses the set with
     what it threw (step 5's decision: the write did not happen as asked).
   - **A logpoint hole** that throws renders the watch window's result in its braces,
     `{'Raises.Quotient' threw an exception of type 'System.DivideByZeroException'}`. The
     braces are what says a hole is not a value; the logpoint's own rule (`logpoint.rs`:
     the hole says what the watch window would have said) is the reason the text follows
     the watch window now that the watch window tells the two apart. A refusal keeps its
     sentence.
   - **A breakpoint condition that throws behaves as vsdbg's does. Decided by the user,
     2026-10-26** (the question this work left open: should a condition that *throws* differ
     from one that cannot be evaluated?). What vsdbg and Visual Studio do, from public
     sources only (vsdbg is never decompiled): Microsoft's "Use the right type of
     breakpoint" (learn.microsoft.com, `using-breakpoints`, "Create a conditional
     expression") -- "If you specify a breakpoint condition with valid syntax but invalid
     semantics, a warning message appears the first time the breakpoint is hit. In either
     case, the debugger breaks when it hits the invalid breakpoint. The breakpoint is
     skipped only if the condition is valid and evaluates to `false`"; and vsdbg's wording,
     quoted in dotnet/vscode-csharp#2683 (2018, VS Code's Debug Console): "The condition for
     a breakpoint failed to execute. The condition was '<condition>'. The error returned was
     '<error>'." -- the sentence netcoredbg copied and hexdbg already sent. So a throw and an
     unreadable condition are treated alike: **the stop is taken and the condition and the
     error are said**. What changed is the error: for a throw it is now the throw, in
     Visual Studio's words for one -- `'<operand>' threw an exception of type '<T>'`, the
     operand that threw as written (`condition::operand`) -- where it was the refusal
     sentence "'<operand>' is not evaluated: the call threw <T>", which said a throw was a
     refusal. A condition that cannot be evaluated keeps its sentence, as recorded. The
     public record does not give vsdbg's exact error text for a throw; this is the evaluator's
     own vsdbg answer for one (above), so the two surfaces say a throw the same way. Not
     changed, and named for the user: vsdbg writes the failure to the Debug Console (#2683);
     hexdbg says it on the breakpoint (a `breakpoint` changed event with the message, as
     netcoredbg does), for both kinds of failure. (The user kept that on 2026-10-31, decision
     (a); since 2026-11-01 `logging.failedBreakpointConditions: true` also writes the same
     sentence to the Debug Console, vsdbg's way.) Engine test
     `funceval_calls::a_breakpoint_condition_that_throws_stops_and_says_what_it_threw`
     (`always` throws, `never` refuses), DAP test `throws.rs` (an interpreted throw).
   - **A null through a static that may show an unrun initializer** (section 8 question 3's
     doubt grown into the sentence): under `never` it stays a refusal, because the doubt is
     the answer and hexdbg will not resolve it; in a mode that runs initializers the
     sentence says the default is the program's own, so the dereference is the program's
     `NullReferenceException` and is a throw.
   - **A throw is doubted as a value is.** Under `onRequest`, an implicit read that threw
     after reading a static as its default, where that type's initializer may not have run
     (question 3's doubts, at any depth), is offered rather than answered:
     `MethodCallTest2.member1.Calc2()` calls through a `member1` the initializer would have
     set, the program answers 6, and presenting `NullReferenceException` would be a
     confident wrong answer. Found by the first whole-suite run on the change, which showed
     exactly that row as a throw. Under `never` there are no doubts to consult (nothing is
     watched); the root's note does that work, and until 2026-10-26 the binder's
     `Type.field.Call()` path (`binder::through_type`) dropped it, so there the throw was
     presented. **Fixed 2026-10-26:** `values::static_of_type` answers the note as
     `static_of_class` does, `through_type` carries it to the first link, and a call through
     a null receiver grows it as a member read through one already did; under `never`
     `MethodCallTest2.member1.Calc2()` is the doubt's refusal (engine test
     `null_conditional::a_call_through_a_types_doubted_static_is_not_presented_as_a_throw`,
     which fails with the fix off).

   The harness (difftest/README.md, "A throw answered as a throw, and `presentationHint` in the
   capture"; merged and re-triaged 2026-10-26 against fresh captures): the throw rows agree
   with netcoredbg on `success` and `type` and differ in `.result` (59 rows, gap on netcoredbg,
   whose result is the exception as the value) and, since the capture records
   `presentationHint` (the user's decision, 2026-10-26), in the hint netcoredbg never sends
   (97 rows, gap on netcoredbg, netcoredbg#239); an onRequest offer's `lazy` hint is
   `expected` (159); the doubted-static rows are offered; 283 superseded refusal-shape
   entries pruned by rule (the patch's own prune of 187, judged against pre-merge captures,
   was not taken).

   **Also since the merge (2026-10-26):** a walked view's indexer that throws
   (`walked::threw`) is a typed throw, as the patch made it; a `switch` expression with no
   matching arm is the program's `System.Runtime.CompilerServices.SwitchExpressionException`
   as a typed throw (`patterns.rs`, was its sentence as a message -- whole and as an operand,
   `tests/patterns.rs`); an index past the end of an array the evaluation built is the
   program's `IndexOutOfRangeException` (`built_chains.rs`). From the binder work merged the
   same day: a reference cast whose `castclass` would fail (`(string)(object)chain`) is the
   program's `InvalidCastException` as a typed throw (`binder::cast_to`, was a refusal
   sentence; `binder_basics.rs`), and `Max`/`Min`/`Average` over an empty built sequence --
   already a typed throw through the interpreter -- is asserted in the throw shape
   (`built_chains.rs`).

   **Decided here, and open to the user:** `type` is the exception's type alone. vsdbg's is
   `int {System.Exception}`, the expression's static type and then the exception's; hexdbg's
   binder has no static type for an expression the throw interrupted (it binds by the values
   it reaches), so it names the one type it knows rather than guess the other. (A property
   row has its declared type in hand; it follows the same rule for one answer in both places,
   and the question stays the user's.) **Superseded 2026-10-31: the user chose Visual
   Studio's `declared {thrown}`** ("Built 2026-10-31", below); since 2026-11-01
   `throwTypeFormat: "thrown"` gives the exception's alone again, for a developer who wants
   it (CONFIGURATION.md, "Preference settings"). (The difftest capture records an `evaluate` answer's
   `presentationHint` since 2026-10-26; the engine's tests, `hexdbg/tests/throws.rs`, see it
   over the wire.)

   **The three that were still refusals, built 2026-10-26 (linux-x64).** Until then this
   paragraph said "Not built" of each.

   - **A property row whose getter throws** (`values::property_row`). What Visual Studio
     shows, from public sources only (vsdbg is never decompiled): its C# result formatter is
     Roslyn's `ResultProvider` (MIT, `src/ExpressionEvaluator/Core/Source/ResultProvider`,
     read at `e3c31f1`, 2026-10-23), whose `Resources.ExceptionThrown` is `'{0}' threw an
     exception of type '{1}'`, formatted for a row by `ValueHelpers.GetExceptionMessage` with
     the row's *full name* (`result.FullNameWithoutFormatSpecifiers ?? result.Name`), the
     type `declared {runtime}` (`GetTypeName`), and an expansion of the exception's own type
     (`CreateDataItem`: `value.HasExceptionThrown() ? GetTypeExpansion(..., value.Type, ...)`),
     whose children have no full name. The two oracles, read off the wire (`DIFFTEST_DAP_LOG`,
     `members`, `Raising`): netcoredbg runs the getter and shows the exception as the value,
     `{System.InvalidOperationException}`, type the exception's, expandable, no hint (its
     `evaluate` shape, netcoredbg#239); sharpdbg shows the exception's `ToString()` -- type,
     message and stack trace, with the source path -- type the exception's, expandable, no
     hint on a row. hexdbg until 2026-10-26: `<unavailable: the getter threw
     System.InvalidOperationException>`, type empty, not expandable, a listing not having been
     an evaluation the user asked for. **Now** the row is answered as the watch window answers
     an expression: `'raising.Refused' threw an exception of type
     'System.InvalidOperationException'` (the row's full path, `Source::text`; a static row
     `Ns.Type.Name`), type the exception's, `failedEvaluation`, the exception behind the
     reference where the program holds it (an instance row on a live receiver, re-read through
     its path, `Source::Exception`). **Per mode**, which is the getter's, not the throw's: a
     getter the interpreter runs to its end is not program code run (nothing moves in the
     program), so what it raised is the row's answer in every mode, exactly as its value would
     have been -- `Refused` and `Quotient` read the same under `never`, `onRequest` and
     `always`, with no object (the interpretation raised it; Visual Studio, which func-evals,
     would have one -- **since 2026-10-31 made in the program under `always`**, the user's
     decision (g), "Built 2026-10-31", below); a getter that needs a call made in the program (`Loaded`, a P/Invoke
     whose library is absent) is refused under `never`, **offered under `onRequest`** -- the
     throw arm comes after the offer arms, as in `evaluate` -- and taking the offer answers the
     throw (`'raising.Loaded' threw ...`, opening to the program's `DllNotFoundException`);
     under `always` it is that throw at once. A throw computed from a static read as its
     default where the initializer may not have run is offered under `onRequest`, as a value
     would be (the `evaluate` rule above): `corpus/FuncEval`'s `Holder.LabelLength` reads
     `Label` as null before its initializer has run, and the row is offered, not answered as a
     `NullReferenceException`; once the initializer has run it reads 6
     (`funceval::on_request_offers_a_static_row_in_the_tree`, which fails with that arm off). The taken offer and a `setVariable` read-back now
     name the full path as well (`thrown_answer` formats `source.text()`, which for an
     `evaluate` is the expression itself). Tests: engine
     `funceval_rendering::a_property_row_whose_getter_throws_is_answered_as_a_throw` (the three
     modes), DAP `throws.rs::a_property_row_whose_getter_throws_is_a_failed_evaluation_on_the_wire`;
     both fail with the arm off.
   - **A lambda the expression wrote whose body throws.** Built the same day by the lifted
     `int?` work (`27424a7`), and taken as it is rather than as a second mechanism: the
     engine's `invoke_delegate` keeps the body's throw type and the interpreter asks for it
     (`cil::Memory::delegate_threw`) where the delegate's failure arrives, raising it as the
     program's exception at the `Invoke`. Outside a `try`, so `nums.Select(n => 10 / (n -
     n)).First()`, `FindIndex(p => 1 / (p.Age - p.Age) == 0)` and `Exists(p => p.Age % (p.Age -
     p.Age) == 0)` are the program's `DivideByZeroException` as a typed throw (.NET 10, a
     scratch program, 10.0.13: all three raise it). **The catch rule holds**:
     `youngest.Apply(p => p.Age / (p.Age - 27))`, inside `Person.Apply`'s `catch`, is still
     the refusal "the lambda failed inside a try block ...". The exception is one the
     evaluation raised itself, so no object, as for `walked::threw` and a built array's
     `IndexOutOfRangeException`. Not covered then: a body that is a member chain answering an
     object (`lambda_body_object`, `p => p.Home`) and throws through a null on the way --
     no corpus value reached it -- **built 2026-10-26** (section 8, "Built 2026-10-26 ... a
     lambda through a null, and a struct through a live parameter"); and a
     body whose call made in the program threw loses that exception's object across the
     boundary (the type alone is carried). Tests (this branch):
     `built_chains::a_lambda_whose_body_throws_is_answered_as_a_throw` (every mode;
     `Select(...).First()` where the iterator's `CurrentManagedThreadId` call is made), DAP
     `throws.rs::a_lambda_whose_body_throws_is_a_throw_on_the_wire`; `linq` gains the
     `Select(...).First()` row.
   - **A type initializer that throws.** Section 8 question 3's rules for initializers are
     unchanged and decide *when* one runs: never under `never` (the static's doubt is the
     answer), on the request under `onRequest` (the offer taken, or a `repl` evaluate),
     whenever a read needs one under `always`; conditions and logpoints never run one. What
     changed is the answer when the run throws: the runtime hands the eval its
     `TypeInitializationException` (measured above, `EvalException`), which is exactly what the
     program's own read of the type raises, then and at every later read (.NET 10, a scratch
     program: `Bad.Value` twice, `TypeInitializationException` both times). So it is a throw,
     not a refusal: `'Throws.Value' threw an exception of type
     'System.TypeInitializationException'`, opening to the exception (its `_innerException` the
     initializer's own `InvalidOperationException`). The failure is still remembered per
     session, now as the throw (`Process::init_failed`, `InitFailed::Threw`), with the eval's
     strong handle kept so every later read (`Throws.Value + 1`) answers the same exception and
     the reference opens: `Source::Exception`, re-reading a path whose plain read now reads the
     storage the failure left, takes the held exception of a failed type the read noted. An
     initializer that did not finish for another reason (aborted at the timeout, the program
     gone) is still a refusal with what it said (`InitFailed::Refused`). A listing still keeps
     its row's own reading (recorded above). Tests: `funceval::always_runs_the_initializer_and_reports_one_that_throws`,
     `funceval::on_request_offers_a_lazy_node_and_runs_it_when_asked`, DAP
     `throws.rs::a_call_that_throws_in_the_program_is_a_throw_with_its_exception_to_open`; each
     fails with the throw arm off. No scenario reaches a throwing initializer (`FuncEval` has
     none), so no recorded row moves for this one.

   **Built 2026-10-31 (linux-x64): the user's decisions (b), (f) and (g) on how a throw is
   presented** (NEXT.md, "Decided by the user 2026-10-31", the questions of 2026-10-26).

   - **(b) The `type` reads as Visual Studio's: the declared type, then the exception's in
     braces.** What Visual Studio shows, from public sources only (vsdbg is never
     decompiled): vsdbg's own wire answer for an expression that throws, quoted by
     netcoredbg's maintainer in netcoredbg#239 -- `"result": "'Bcd(5,6)' threw an exception of
     type 'System.Exception'"`, `"type": "int {System.Exception}"` (`Bcd` returns `int`); and
     the formatter behind it, Roslyn's `ResultProvider.GetTypeName` (MIT,
     `src/ExpressionEvaluator/Core/Source/ResultProvider/ResultProvider.cs`, read at
     `d53e65c`, 2026-10-31), which writes `string.Format("{0} {{{1}}}", declaredTypeName,
     runtimeTypeName)` -- the runtime type of a value that threw being the exception's --
     whenever the two names differ, the declared type alone when they are the same (a property
     of type `Exception` whose getter throws `System.Exception` reads `System.Exception`) and
     for a pointer, and includes a nullable declared type's runtime type when the evaluation
     threw (`ExceptionThrown`). `Thrown::type_text` is that rule. **Where the declared type
     comes from:** a property row's is its getter's return type under the receiver's type
     arguments (`Listed::declared_type_name`, the type a value it returned is read at); an
     `evaluate`'s, a taken offer's and a `setVariable` read-back's are worked out from the
     path's text by declarations alone, nothing evaluated (`binder::static_type_name`):
     `declared_type` (a local's or parameter's slot, a field or property of the frame's class,
     members, indexers and calls by their declarations, a cast's target), and the two roots
     it left out that throws meet most -- a bare call of the frame's class (`method_with_exc()`,
     vsdbg's `Bcd(5,6)`) and a type-qualified static (`Probes.FiveAsLong`, `Calls.Throws()`,
     `Ns.Type.Member`) -- and an operator over primitives by C#'s promotion rules
     (`numbers[0] / total` is `int`). **Where it is not known, the exception's type alone**,
     as before, rather than a guess. *Until the follow-up below* that was: a LINQ extension
     method (`nums.Select(...).First()`), a generic method whose type arguments are inferred
     (`ConvertAll`), a `??`, a parenthesised `?.` group, a null-conditional chain whose last
     link is a value type, and a member after a cast to `T?` or a lifted operator. On the wire:
     `'Probes.FiveAsLong' threw ...` is `long {System.InvalidCastException}`,
     `'raised.Getters.Refused' threw ...` is `int {System.InvalidOperationException}`,
     `'(string)(object)chain' threw ...` is `string {System.InvalidCastException}`. Both
     oracles answer a throw typed by the exception alone (netcoredbg `System.X`, sharpdbg the
     same where it types one), so every throw row whose declared type is known diverges from
     them by design; difftest records those per class as `expected` (the user's decision,
     Visual Studio's shape), each note citing this paragraph.

     **The walk's gaps, closed 2026-10-31 (linux-x64, an agent worktree).** `binder::
     expression_static_type` replaces the old two-step (`declared_type`, then two roots, then
     operators); still nothing evaluated -- every type is a declaration's, a cast's, a
     literal's, or C#'s rule over those. What it adds, each checked against the C# compiler (a
     scratch program's `typeof(X)` from `T<X>(Func<X> f)` over the corpus's declarations, .NET
     SDK 10.0.402):
     - **a parenthesised operator or cast with a member after it** (`Root::Folded`): the
       operator's type by the lifted rules (`lambda_body_type_lifted`, the typer lambda
       inference already used, with every non-literal operand typed by this walk) --
       `((int?)null).Value` is `int`, `(noneInt + 1).Value` is `int` (`noneInt + 1` is `int?`);
     - **a parenthesised `?.` group** (`Root::Group`): the group's own type, lifted --
       `(child_null?.i_child).Value` is `int` (the group is `int?`, §12.8.8);
     - **a `?.` chain ending at a value type** is that type's `T?` (§12.8.8, the lift at the
       end of a chain whose own spine has a `?.`/`?[`, never through parentheses):
       `raised?.Getters.Refused` is `int? {System.InvalidOperationException}`, `nums?.Count`
       `int?`;
     - **a call by the binder's own overload resolution and inference** (`static_call_type`):
       first, where every overload of the arity declares one return type naming no method type
       parameter, that type (`Array.FindIndex(maybes, ..)` is `int`, `list.Exists(..)` `bool`);
       otherwise `resolve_overload`/`bind` -- the code that binds the call for evaluation --
       over arguments typed by this walk (`static_argument`: a lambda as itself, a literal
       constant by its value, anything else by its static type and what that converts to), and
       the chosen method's return type under the type arguments it inferred, the receiver's
       extension methods where none of its own applies. **Reused, not re-implemented, because
       it runs without evaluating anything:** resolution reads an argument's type name, its
       bases and interfaces, and whether it is a constant; inference unifies those names and
       types a lambda by typing its body (`lambda_result_type`, by declarations); nothing in
       either reads a value. So `trips.ConvertAll(t => t.Next.Next).Count` is `int`,
       `roamers.Select(p => p.Home.City).Last()` `string`, `trips.Select(t => t.Next.Next).Last()`
       `Linq.Trip`, `trips.Select(t => t.Next.Start).Last()` `System.DateTime`,
       `nums.Where(n => n > 100).Average()` `double`, `prices.Skip(3).Max()` `decimal`;
     - **`??`** by §12.15: through the lifted typer for a primitive `T?` (`noneInt ?? (int)noneInt`
       is `int`, `noneInt ?? someInt` `int?`), else `A0`/`A`/`B` by identity, a reference or a
       boxing conversion (`noneText ?? noneText` is `string`, `obj ?? text` `object`);
     - **a keyword-qualified static** as a type-qualified one (`string.Empty.Substring(5)` is
       `string`, `int.Parse(s)` `int`).
     **Still the exception's alone:** a call whose argument nothing types (a lambda whose body
     the typer does not take, an argument naming something undeclared), an overload set that
     resolution cannot settle without values, a `void` call, a user-defined operator's result
     (`testClass == null` throws from `op_Equality`, which is `bool` to C#; operators over
     program types are not typed here), a generic type's statics, and anything with a
     conditional whose branches are references. Tests: `nullable_members.rs` (the four rows that
     said "a follow-up", and `a_throw_is_typed_through_lifts_coalescing_and_keyword_statics`),
     `built_chains.rs` (`thrown_type`, now a table of the compiler's answers, and the empty
     `Max`/`Min`/`Average` rows); each fails with the change off (checked).
   - **(f) `namedVariables` on a throw's reference**, as on any other object's: the
     exception's rows -- its fields and property rows, and `Static members` where its type has
     statics -- counted as `describe` counts an object's (`values::thrown_named_count`),
     without rendering the exception (a throw's row shows the throw, so no `ToString()` runs
     for it). None where no object is behind the throw.
   - **(g) An exception an interpretation threw is made in the program, where a call into it
     is allowed.** The user's decision: "build the object". **Where it is allowed:** exactly
     where the request's replay makes what it records (`funceval::makes_calls`, set by the
     session's rounds under `Allow::Run`) -- `always`, and `onRequest` on the user's own
     request (a `repl` evaluate, a taken offer, the parts of a value asked for). Under `never`
     there is no replay; under `onRequest` an implicit read (a watch, a hover, a listing)
     records and names calls but makes none, and the throw is *not* turned into an offer for
     the object's sake -- the throw is already the answer and needed no call -- so it keeps
     the shape it had, no object; a breakpoint condition and a logpoint have no replay. That
     is "never made in the program" honoured: under `never` nothing new exists in the program
     because of an evaluation. **What is made, by how the interpretation threw:**
     - `throw` of an exception object the interpreted code built (`throw new
       InvalidOperationException("getter refused")`; `cil::LastThrow::Built`, kept by the
       interpreter at its `throw`): the class allocated without a constructor
       (`NewParameterizedObjectNoConstructor`, the struct-box path, whose allocation of a
       class is the object itself) and given **exactly the fields the interpreted constructor
       wrote** -- `_message`, `_HResult`, a parameter name -- strings made first, each one a
       round of the replay. No constructor runs again in the program, so the made object is
       the interpretation's object field for field; calling `.ctor(string)` with the message
       instead would have read a message as a parameter name for `ArgumentNullException`,
       `ArgumentOutOfRangeException` and `ObjectDisposedException`. Not made (no object) where
       a field holds what only the interpretation has (an object it built, a lambda).
     - An exception the interpreter raised in the runtime's place whose runtime text is the
       type's own default message -- `NullReferenceException`, `DivideByZeroException`,
       `IndexOutOfRangeException`, `OverflowException` (CoreLib 10.0.13 `Strings.resx`:
       `Arg_NullReferenceException`, `Arg_DivideByZero`, `Arg_IndexOutOfRangeException`,
       `Arg_OverflowException`, which the runtime's own raises use): `new T()` made in the
       program, so its `Message` is what the program's raise would have said.
     - **Not made, in any mode (recorded gaps):** an `InvalidCastException` the interpreter
       raised (the runtime's text names both types -- "Unable to cast object of type 'X' to
       type 'Y'." -- where `new InvalidCastException()` says "Specified cast is not valid."),
       a lambda body's throw (carried across
       the delegate by its type alone, `cil::LastThrow::Carried`: its message is not known),
       and **the engine's own reads** -- a member, an element or a call's receiver through a
       null, an element past an array's or a list's end, a division by zero or a `MinValue /
       -1` in the fold, a
       walked view's indexer, a failed reference cast, a `switch` with no arm (`Error::thrown`
       outside an interpretation): no interpretation threw them, and building them would mean
       a second mechanism; each still answers the throw with no object to open.
     **The closest the runtime permits, and what it is not:** the made exception was never
     thrown in the program, so it has no stack trace (`StackTrace` reads null, `_stackTrace`
     is unset) where Visual Studio's -- thrown by a func-eval of the getter -- shows the
     getter's frames; and like a `[DebuggerTypeProxy]` it is made again, through the replay,
     each time the answer is read again (an expansion re-evaluates its path), so two
     expansions are two objects with the same fields. Each is a strong handle the request
     holds and lets go with the replay (`ReplayGuard`).
   - Tests (each fails with its change off; checked by turning each off): DAP
     `throws.rs::a_getter_the_interpreter_runs_alone_opens_to_an_exception_made_in_the_program`
     ((g): the three modes, the listing, `repl` and `hover`; `_message` is `getter refused`
     and `Attempted to divide by zero.`; (f) on each), the type in every `throws.rs` test (b),
     `namedVariables` in `a_call_that_throws_in_the_program_is_a_throw_with_its_exception_to_open`
     and `a_property_row_whose_getter_throws_is_a_failed_evaluation_on_the_wire` (f); engine
     `funceval_rendering::a_property_row_whose_getter_throws_is_answered_as_a_throw` ((g)
     under `always`, (b), (f)), `funceval::always_runs_the_initializer_and_reports_one_that_throws`
     ((b), (f)), the types in `basics`, `binder_basics`, `built_chains`, `enumerators`,
     `lifted` and `null_conditional`; unit `error::tests::a_throws_type_is_the_declared_type_then_the_exceptions`.

   **Built 2026-10-31 (linux-x64, an agent worktree): `MinValue / -1` is the runtime's
   `OverflowException`.** *What the runtime throws* for `int.MinValue / -1`, `int.MinValue % -1`
   and `long`'s over operands that are not constants: `System.OverflowException` ("Arithmetic
   operation resulted in an overflow.") for all four, in `checked` and `unchecked` code alike --
   measured on linux-x64 .NET 10.0.13 (a scratch program, `[NoInlining]` operands) -- and on
   arm64 the same by the JIT's own code at v10.0.13 (read, not run: `codegenarm64.cpp`'s
   `genCodeForDivMod` checks a `-1` divisor and a `MinValue` dividend and jumps to
   `SCK_ARITH_EXCPN`, which `flowgraph.cpp` maps to `CORINFO_HELP_OVERFLOW`, which
   `jithelpers.h` binds to `ThrowHelpers.ThrowOverflowException`; arm64 has no remainder
   instruction, so `morph.cpp`'s `fgMorphModToSubMulDiv` rewrites `%` to `a - (a / b) * b` and
   the `/` carries the check). ECMA III.3.31 names `ArithmeticException`, the base class; the
   runtime raises the subclass. *What the compiler does with constants:* `int.MinValue / -1` and
   `-2147483648 / -1` are CS0220 ("The operation overflows at compile time in checked mode"),
   `unchecked(...)` folds them to `-2147483648`, and `% -1` folds to `0` in either context, never
   an error (the .NET 10 compiler, 2026-10-31). *What hexdbg does now:* the interpreter's
   `div`/`rem` raise `OverflowException` (`cil::interp::int_op32`/`int_op64`; they raised
   ECMA's `ArithmeticException`, and since `OverflowException` is one of the runtime raises
   whose text is the type's default, an interpretation that throws it now gets the object made
   in the program under (g)'s rules); the fold's `/` and `%` raise it where the operands are not
   both constants (`PrimError::IntegerOverflow`; it wrapped silently, `int.MinValue / -1`
   answering `-2147483648` and `% -1` answering `0`). Two literal constants keep the fold this
   evaluator takes for every constant, Roslyn's unchecked one (`-2147483648 / -1` is
   `-2147483648`, the corpus test's `uncheckedConstant` column), so CS0220 is not reported, the
   recorded divergence for `2147483647 + 1` (`primitive.rs`'s header). **One edge stays open:**
   the fold reads `int.MinValue`, a `const` field, as a value and not a constant, so
   `int.MinValue / -1` throws `OverflowException` where the compiler says CS0220 (and
   `unchecked(...)` folds); making a `const` field a constant operand would reach further than this
   (§10.2.11's constant conversions decide a mixed operator's type, and every `const` read
   would start taking them), so it is left to be decided.
   Tests: `cil` `division_by_zero_and_min_over_minus_one_are_the_programs_exceptions` (`div`,
   `rem`, 32 and 64 bits), engine `built_chains::min_value_over_minus_one_is_the_runtimes_overflow`
   (the fold at the root and in a lambda body, the constants, CoreLib's `Math.DivRem` through
   the interpreter); each fails with the change off.
5. **Runaway interpretation. Answered, and built: `cil::Budget`.** Four limits, because they
   bound different failures: 1,000,000 instructions (a loop that makes progress), two seconds
   of wall clock checked every 1,024 instructions (a loop that blocks inside a `Memory` call —
   reading the clock on every instruction costs more than the loop it guards), 64 frames, and
   1,024 stack slots. Every number is a first guess and the scenario that tunes them does not
   exist yet; the reference point when it does is netcoredbg's own "Evaluation timed out." at
   `TestTimeOut()`. **What the response says** follows question 4: a budget is a *refusal*,
   not a throw, so `success: false` and a message naming which budget ran out and what was
   being evaluated. A half-finished interpretation is discarded whole — no partial value is
   ever reported, and by construction there is nothing to salvage, because the debuggee's own
   state was never touched.
6. **Fallback thread affinity. Answered: the evaluator runs on the controller thread, and
   `call_out` is reached only from the instruction loop.** Hard-won fact 1 of this project is
   that `Continue` must never be issued from inside a managed callback, and a func-eval *is*
   a Continue — `ICorDebugEval::CallFunction` runs the process until the eval completes. So
   the rule is structural rather than a lock: an evaluation is a request to the controller
   thread, which owns the ICorDebug process and is the only caller of `Continue`; the
   interpreter calls `call_out` from its own loop and nowhere else; and `Memory`'s `&mut self`
   means it cannot be holding a second borrow of engine state while it does. A `call_out`
   reached from any other thread is a bug, and the engine's implementation asserts rather
   than deadlocking, because this re-entrancy failure presents exactly like an attach failure
   and is expensive to diagnose from the symptom.
7. **`$returnValue`. Answered: not Phase 3, its own item, and the parser already carries it.**
   The evaluator's whole share is one token, which `csharp-expr` lexes as a `PseudoVar`
   today. The rest is *stepping* work: `ICorDebugCode3::GetReturnValueLiveOffset` gives the
   IL offsets where a return value is live, the stepper has to set those and stop at one, and
   `ICorDebugILFrame3::GetReturnValueForILOffset` reads it — a session feature, not an
   expression feature. **No scenario asks for it** (nothing in `difftest/scenarios/` or the
   corpus mentions `$returnValue`), and the rule that has served this project is that a
   feature arrives with the scenario that measures it. So: the binder resolves `$returnValue`
   when the session has one recorded, the session machinery is a separate roadmap item, and
   the scenario comes first.

   **Built 2026-10-04 (Windows), smaller than predicted.** The stepper machinery above was
   not needed: a step that completes with `STEP_RETURN` is already stopped at the call's
   return address, which is the native offset `GetReturnValueLiveOffset` would have named,
   so `session::return_value_after_step_out` only has to say *which* call -- and the runtime
   answers that itself, refusing every call whose return address is not the current one
   (`CordbJITILFrame::GetReturnValueForILOffsetImpl`). The caller's IL is decoded with
   `cil::opcode::decode`, every `call`/`callvirt` is tried nearest the frame's IP first, and
   the first the runtime confirms is the value. `void` and non-primitive struct returns are
   the runtime's own refusal (`EnsureReturnValueAllowed`) and produce no row. The evaluator's
   share was three one-line arms: `ExprKind::PseudoVar` is a name wherever `Ident` is one,
   because the session lists the debugger's variables (`$exception`, `$returnValue`) in
   `FrameInfo::pseudo` and `frames::locals` puts them ahead of the program's, so the tree and
   an expression cannot disagree about them. The scenario is `stepping.json`'s four
   step-outs (`$returnValue` rows on `call_add`, `read_property`, `call_local`,
   `call_lambda`); the values the source fixes -- 5, 8, 8, 12 -- are asserted in
   `crates/engine/tests/stepping.rs`, since neither oracle reports a return value.

8. **An evaluator-owned heap: may the interpreter allocate objects in *our* process?
   Answered 2026-09-19 (Windows), and the answer is yes in two stages, split at "intermediate
   or result".** This is the largest change to the value model since M0, so it is answered
   here, before code, with the rows that force it counted rather than asserted.

   **What refuses today, measured against the current adjudications.** `375` entries refuse
   with "the interpreter does not allocate in the debuggee; an allocation is a func-eval" —
   152 in `nc-exceptionbreakpoint`, 116 in `nc-nojmcexceptionbreakpoint`, 57 in
   `nc-evalarraysindexers`, 20 in `nc-evaluate`, and the rest across `graphs`,
   `nc-extensionmethods`, `linq` and `collections`. A further `93` are keyed to the
   `NewString` refusal (string assignment, M6's slice) and `32` to "a string this evaluation
   built", which is the M4 leftover `dict["literal"]` — the comparer hashes a string that has
   no address because we would not allocate one. The distinct expressions behind the 375 are
   only 33, and they are the shape of the whole question: `dictis[…]` (a default comparer),
   `list.FindAll(…)` and `nums.Take(2)` (a new collection), `nums.Where(…)` (an iterator),
   `s.WordCount()` (a `string[]` from `Split`), `method_with_exc()` and `$exception`'s
   property rows (a message, a `ListDictionaryInternal`).

   **The precedent is already in the value model, and it is not a small one.**
   `Value::Str` holds a `System.String` that does not exist in the debuggee; `Value::Boxed`
   holds a box this evaluation made; `Value::Struct` holds a value type by value, ours. All
   three were admitted under one sentence — *the debuggee has no such object, so this has no
   identity to compare and is never handed back live*. The question here is whether that
   licence extends from leaves to **reference types and object graphs**, and the answer is
   that it does, with one line drawn that the leaves never needed.

   **The line: an object we build may be an *intermediate*, and may not be a *result*.**
   Stage 1 is every allocation that exists to be consumed by further interpretation — the
   comparer `Dictionary.FindValue` news up, the iterator `Where` returns to `Count`, the
   `ListDictionaryInternal` that `Exception.Data`'s getter allocates before returning
   something else. The reader never sees them; they exist for one evaluation and die with
   it. **Handing one back as the answer is stage 2 and a separate decision**, because it is
   the only part that changes what a person is shown: expanding `list.FindAll(…)` would
   display a `List<int>` that exists nowhere, with `_items` and `_version` fields the program
   never wrote. Stage 1 refuses that and names the type it would have had to build.

   **Why stage 1 is not merely safe but *more* honest than either oracle.** netcoredbg and
   sharpdbg answer these by func-eval, which allocates the object **in the program under
   inspection** — netcoredbg#238 is that expanding `$exception` mutates the exception, and
   this suite measures it directly. An object built in our process changes nothing in the
   debuggee. The comparison is not "our object versus the real one", it is "our object versus
   a real one the debugger created as a side effect of being asked".

   **What has to be decided with it, and none of these are free:**

   * **Identity.** `Value::Obj(Ref)` means *the debuggee*, and `Ref` is the object's address —
     `intern` dedupes on it because `ceq` compares handles and a `LinkedListNode` answered
     wrongly when it did not. A local object must not share that space. It gets its **own
     `Value` variant**, not a reserved `Ref` range: a variant makes every site that assumed
     `Obj` means "in the debuggee" fail to compile, where a tagged range would let them
     silently do the wrong thing. That is the same argument `Value::Lambda` was built under
     and it held.
   * **Mutation, and §8 question 1 is not weakened by it.** "An evaluation never writes back,
     ever" is a statement about the *debuggee*. `write_field` refuses unconditionally today;
     it would refuse for `Obj` and allow for a local object, which is what lets a constructor
     run at all. The guarantee gets *stronger*, because it stops being "we never write" and
     becomes "we never write anything the program can see", which is the property that was
     actually wanted.
   * **`Value::Boxed`'s identity bug is fixed by the same work.** A box has value semantics
     where the CLR has reference identity, so `dup` deep-clones one — recorded in `NEXT.md`
     item 8 and still unfixed. A boxed mutable struct is an enumerator, and an enumerator
     that silently resets is a wrong answer or a budget refusal. A local object has reference
     semantics by construction, so boxing becomes one of these.
   * **Arrays too, or `s.WordCount()` stays refused.** `String.Split` returns a `string[]`;
     an object heap without array allocation closes fewer rows than it looks.
   * **A budget.** `cil::Budget` bounds instructions, wall clock, frames and stack slots. It
     gains an allocation count and a total size, for the same reason the others exist: a
     constructor in a loop must refuse rather than exhaust the controller thread.
   * **What stage 2 needs, so it is not started by accident.** A result that is a local object
     has no `ICorDebugValue`, so it cannot take the `Error::Synthetic` path (that is for a
     *rendered* scalar) and it cannot get a `variablesReference` without `values.rs`'s value
     table holding something other than a COM pointer. And the reader has to be told, in the
     presentation and not only in a note, that the object is one the debugger computed. Both
     are real work and neither is stage 1's.

   **What must not change, and is written here so it is not traded away later.** No write
   reaches the debuggee, ever. `Ref` continues to mean an object the program has. `call_out`
   stays a refusal — a local heap is not a licence to func-eval, it is the alternative to one.
   And the first stage lands with its re-triage: 375 entries are keyed to the refusal sentence
   it removes, so **the re-triage is the task**, the same way item 12's was.

   **Stage 1 built, 2026-09-23 (Windows).** `Value::Built(u32)` indexes the interpreter's
   own heap; `Memory::object_layout` lays a class out from metadata (every instance field,
   inherited ones included, keyed by the ids a `ldfld` resolves to) and declines strings,
   delegates, interfaces and abstract types; `Memory::array_type` names `T[]` for `newarr`;
   `Budget` gained `allocations` and `heap_values`; `Interpreter::built_type` is how the binder
   and the getter refuse a built result by type. **Boxes followed the same day** (second
   Windows sitting): `Value::Boxed` is removed, `box` allocates a `Built::Box`, and `unbox`
   hands back a pointer into it — the reference-identity fix this section assigned to stage 1.
   A boxed *result* is shown as its value (`Interpreter::box_contents`): unlike an object, a box
   has no identity a reader could observe. The re-triage is in `NEXT.md`: 336 rows, eight classes,
   and every one of the 377 allocation refusals moved to a named wall.

   **What it taught, which the design above did not predict: allocation had been standing in
   for a placeholder check.** CoreLib's `[Intrinsic]` bodies that only `throw new …Exception()`
   (`Unsafe.AsPointer`, `Unsafe.As`, `RuntimeHelpers.IsBitwiseEquatable<T>`) were refused at
   their `newobj`, which is the right place for the wrong reason. A heap removes that refusal,
   so a heap **needs** the placeholder rule to exist on its own, or an evaluation builds the
   exception and reports the program threw it. `method_body` now refuses that shape by name.
   Any future change that makes more IL runnable should ask the same question: which refusals
   were quietly guarding something else?

   **The shape check was too narrow, found 2026-09-24.** It matched exactly `newobj; throw`,
   and `Unsafe.Add`, `ReadUnaligned` and `WriteUnaligned` are `typeof(T).ToString(); newobj;
   throw` — so `String.get_Chars` and `Span<T>`'s indexer ran a placeholder and were saved by
   an unrelated wall. The rule is now structural (`cil::opcode::throws_unconditionally`):
   `[Intrinsic]`, straight-line code, no `ret`/branch/`leave`, ending in `newobj; throw`.

   **A question this raises for a later sitting, not answered here:** `Unsafe.IsNullRef`,
   `AsPointer` and `As` are pure questions about a managed pointer the interpreter already
   holds, and 313 of the 336 rows stop at one of them. `CLAUDE.md` says do not reimplement
   what the JIT would have done. Whether a pointer's null-ness is "reimplementing the JIT" or
   "a pure function of a value in hand" (`eval::intrinsic`'s rule) is the decision.

   **Decided 2026-09-24 (Windows, by the user): two are admitted, the rest stay refused.**
   `Unsafe.IsNullRef<T>(ref readonly T)` and `Unsafe.As<T>(object)` are answered; `AsPointer`,
   `As<TFrom, TTo>(ref TFrom)` and every other placeholder are not. The line: an admitted
   placeholder's answer must be a question about a value the interpreter *already holds in its
   own representation*, which the JIT's body is only the machine-level spelling of. A
   pointer's null-ness is that (every `ManagedPtr` was made by an address-of on something that
   exists; the one null is the `NativeInt(0)` `Unsafe.NullRef<T>()` makes, and `NullRef` runs,
   it is `AsRef<T>((void*)0)`), and so is handing back a reference unchanged. An address is
   not (our heap has none), and reinterpreting storage is not (a field-map object has no
   layout to reinterpret). **How:** `Body::placeholder` carries the refusal instead of
   `method_body` returning it, the interpreter asks `Memory::jit_intrinsic` to *name* the
   method, answers on the raw arguments (`cil::JitIntrinsic`), and refuses with the
   placeholder's sentence whenever the shape does not fit. **Not through `Memory::intrinsic`**,
   and that was measured, not reasoned: its arguments arrive with pointers followed and boxes
   opened, so the first build asked `IsNullRef` of the *string the entry held*, declined, and
   moved not one row; and `As<T>` on a box would have handed back the box's contents.

   **Decided 2026-10-31 (by the user): two more are admitted, under the same line.**
   `MemoryMarshal.GetArrayDataReference<T>(T[])` and `Unsafe.Add<T>(ref T, int | nint |
   nuint)`, built 2026-10-24 by an agent and held for this decision in `wip/spans-2026-10-24/`
   (taken, ported onto the tree of 2026-10-31 -- the patch no longer applied -- and the folder
   deleted). **The argument the user accepted**, from that folder's README: both fall *inside*
   the 2026-09-24 decision's own stated line -- "a question about a value the interpreter
   already holds in its own representation" -- not outside it. `GetArrayDataReference` is, by
   the JIT's own expansion (a null check, then element 0's address with the range check
   cleared), `ldelema` at 0: an element pointer the interpreter already makes. `Unsafe.Add` is
   answered only where the sum is again a pointer the interpreter represents -- an element
   pointer moved by whole elements, any pointer moved by zero -- never as an address, which our
   heap does not have; and a read through a pointer past the end is refused, not thrown. So the
   list is four (five since the second round, below), and it is **still a list**: every other placeholder stays refused, and each new
   one is admitted by its own decision with its own argument. Not admitted, by name:
   `Type.get_TypeHandle` (a decimal's `CompareTo` inside a lambda under `never` -- the user's
   2026-10-31 decision keeps it refused, no argument having been made for it);
   `GenericArraySortHelper`'s `Unsafe.AreSame` and `ByteOffset` (on the road of a longer
   array's sort, read in the source, not measured);
   `As<TFrom, TTo>(ref TFrom)` (where `ToList()`/`ToArray()` over a `Where` now stop) and
   `AsPointer`, as before. What it bought: "Built 2026-10-24 (linux-x64): a span over the program's array",
   section 8 question 10.

   **Decided 2026-10-31, second round (by the user): a fifth, `Unsafe.IsAddressLessThan<T>(ref
   T, ref T)`, admitted only for two element pointers into the same array.** The argument:
   it is an index comparison, inside the 2026-09-24 line exactly as `Add` is. The interpreter
   represents a `ref` into an array element as the array and an index (`ManagedPtr::Element`,
   or `BuiltElement` for an array the evaluation built), and for two elements of one array the
   order of their addresses *is* the order of their indices -- one past the last included,
   which `Add` makes and LINQ's loops end on -- so the answer is a question about two values
   the interpreter already holds, not an address. Anything else is refused by the
   placeholder's sentence: two different arrays, a field ref, a local, a string's characters
   (`_firstChar` is a field pointer; `Add` never moves it by more than zero, so no two of them
   are ever "provably the same object's element representation"). `IsAddressGreaterThan`,
   `AreSame` and `ByteOffset` were not decided and stay refused. Where it is asked:
   `Enumerable.FillIncrementing`'s `while (Unsafe.IsAddressLessThan(ref pos, ref end))`, which
   every sort after `OrderBy(..)` reaches in `EnumerableSorter.ComputeMap`. What it bought:
   "Built 2026-10-31, second round", after question (d) in the LINQ intermediates entry.

   **Asked for by the user 2026-11-01 ("can't we fix it"), on the Mac: `Vector.IsHardwareAccelerated`
   and `Vector64/128/256/512.IsHardwareAccelerated` answer `false` when the runtime's own code
   asks** (`JitIntrinsic::NotHardwareAccelerated`). Found because the Mac refused what linux-x64
   answered: `FillIncrementing` -- the `IsAddressLessThan` loop above -- takes a vector branch
   first when the list has `Vector<int>.Count` elements, 4 on arm64 and 8 on x64 with AVX2, and
   that branch is made of placeholders (`Vector<T>.Indices` reaches `Unsafe.SkipInit`, then
   `StoreUnsafe` and `As<TFrom, TTo>`). The corpus's `nums` has five, so every `OrderBy(..)`
   aggregate answered on x64 and was refused on arm64 -- and from the source, any list of eight
   would be refused on x64 too. **The argument:** each getter's IL calls itself and the JIT
   answers it; the JIT answers `false` under `DOTNET_EnableHWIntrinsic=0`, a supported runtime
   configuration, so the framework's every vector branch has a scalar branch written to give the
   same answer, and the interpreter takes that one -- the program's own IL, not a reimplemented
   intrinsic (measured on the Mac: a 10-element sort's `Max`, `ElementAt(2)` and `Sum` are the
   same with and without it). Admitting `SkipInit` instead would only have moved the wall to the
   next placeholder in the branch. **Scoped to the runtime's own code** (`Memory::runtime_code`:
   a module beside `System.Private.CoreLib` that is not the user's): asked by the user's
   expression or the user's method the value is observable, and there the program's answer
   stands, `true`, as before. The getter is its own caller (`get => IsHardwareAccelerated;`), so
   the asker is the nearest frame that is not the getter -- a live test found the first version
   answering `false` to `Vector.IsHardwareAccelerated` typed in the REPL. Not reached live on
   x64: the corpus has no program list of eight, and a list the expression builds stops first
   at `GetMethodTable` (`cil` tests the mechanism).

   **Extended to the `Isa.IsSupported` family, taken by the user 2026-12-11**
   (`wip/isa-issupported-2026-11-02`, built and measured on 2026-11-02 and parked until then).
   `get_IsSupported` of any class under `System.Runtime.Intrinsics.{X86,Arm,Wasm,LoongArch,
   RISCV}.` (`Sse2`, `Popcnt.X64`, `AdvSimd.Arm64`, ...) is the same `NotHardwareAccelerated`,
   under the same asker rule: `false` only when the nearest frame that is not the getter is the
   runtime's own code; typed by the user, or asked by the user's method, the program's `true`
   stands. This entry first left the family out, on the worry that "an ISA branch can end in
   `PlatformNotSupportedException` where a scalar one does not". The answer to it is the same
   argument as above: `DOTNET_EnableHWIntrinsic=0` turns every ISA off too, and the framework is
   written to work under it, so a `false` takes a branch the runtime supports. **Evidence of
   absence only** for code the measurements reached: no `PlatformNotSupportedException` was
   met. Found by `bench_web`'s `Headers` rows, where Kestrel's header count is
   `BitOperations.PopCount` of a bit field and every evaluation made `Popcnt.X64.get_IsSupported`
   and `Popcnt.X64.PopCount` in the program -- two round trips, interpreted now
   (`tests/isa_supported.rs`; under `never`, `BitOperations.PopCount(7UL)` is 3, refused before).
   *Measured with it in (linux-x64, .NET 10.0.13):* `cargo test --release` 650 passed, after two
   tests that pin which wall an interpretation stops at were moved one wall on (`Display`'s
   `called` offers `RuntimeHelpers.IsReferenceOrContainsReferences` where it offered
   `Lzcnt.get_IsSupported`, and still expands to `"called 5"`; `Split` with four separators
   stops at the placeholder `Unsafe.Add` where it stopped at `As`). The whole suite live: 6 rows
   re-opened in four scenarios, no wrong answer -- 4 `onRequest` offers renamed the same way
   (`expected`) and 2 `always` rows in `nc-evaluate` where a `RuntimeMethodInfo` is now rendered
   by its `ToString()` at one more stop (the recorded rendering class, `gap` on netcoredbg);
   then 46 of 46. `bench_web`, median ms: `HttpContext.Request.Headers.Count` 12.3 -> **3.7**,
   `Request.Headers.Any()` 12.1 -> **3.6** (netcoredbg 9.8 and 22.8, sharpdbg 8.0 and 7.1 in the
   same run). **One row got slower: `_appHost.FriendlyName` 6.5 -> 8.7.** Its getter reads
   `Environment.MachineName`; with the `IsSupported` walls gone the interpretation reaches
   `Interop.Sys.SetErrNo`, makes it at the leaf, then meets the P/Invoke wall and makes
   `AppHost.get_FriendlyName` whole -- two calls where there was one (`HEXDBG_TRACE`). The same
   answer; the leaf call made twice that the outermost-escalation entry leaves uncovered, now on
   one more row.

   **And `Environment.CurrentManagedThreadId` (same day, same decision-maker): admitted as a
   named read of debuggee state, not as an intrinsic.** It is program state, so
   `eval::intrinsic`'s rule excludes it and still does; `call_out` answers this one FCall by
   reading the stopped thread's `Thread._managedThreadId` (frame → chain →
   `ICorDebugThread::GetObject` → the field), the read the thread list already makes for a
   name. Nothing runs, nothing is written, and a thread with no managed `Thread` refuses.
   Every LINQ iterator's base constructor stores it.

   **What it bought, measured (and the "313 rows" above was wrong).** Only the 19
   `dictis[...]` spellings reached `AsPointer` through `IsNullRef`. The `$exception` getters
   and `Delegate.Method` reach it through `ObjectHandleOnStack.Create(ref T)`, a raw address
   for a QCall, which stays refused. The 10 `Unsafe.As` rows were `HasSingleTarget
   (System.Delegate)`, not `Method`. Found keys now answer and agree with netcoredbg (17
   spellings); `HasSingleTarget` answers `true` (10); missing keys run the program's own
   `KeyNotFoundException` road to a `System.SR` static; `words.Max` reaches the user's lambda.
   The thread-id read finds no `Thread` object on any corpus thread (the runtime makes it
   lazily; the FCall's id lives in the native thread, which ICorDebug does not expose), so
   the four iterator rows refuse by name. Details and the table in `NEXT.md`, 2026-09-24.

   **Exception clauses (2026-09-24, Windows, evening): `finally` and `fault` run, `catch`
   and filters never do, and an exception one of them would see is refused.** The clauses
   are not in what `ICorDebugCode::GetCode` returns; they follow the code in the same body,
   so `method_body` reads them from the image at the method's RVA (`GetMethodProps` had
   always returned it and `metadata.rs` dropped it) through `cil::header`, the II.25.4 format
   as a pure function over a reader. The file, not the loaded image, for the reason
   `InitializeArray` already gave (`engine::pe`); the section table is read once per module
   and each method's clauses once per session. **The header's code size is checked against
   the IL ICorDebug returned**, because a clause is a pair of offsets into one particular
   IL, and unreadable clauses are an error rather than an empty table: a body run without
   them would skip its `finally` and report as thrown an exception the program catches.

   `leave` empties the stack and runs the `finally` of every block it leaves, innermost
   first, skipping a block that also contains the target (every `using` inside a
   `foreach`); `endfinally` moves to the next or to the target. A throw first asks every
   live frame whether its current instruction is inside a `try` with a `catch` or a filter
   (the CLR's first pass finds a handler before any `finally` runs) and **refuses** if one
   is, naming the frame: "the evaluation threw" would be a confident wrong answer where the
   program handles the exception and goes on. The check does not ask whether the `catch`
   *matches*; the safe side of not knowing. Otherwise the exception leaves each frame through
   its `finally` and `fault` handlers, and a handler that throws replaces it. A lambda that
   fails under a live `catch` is refused the same way, because the implementation reports a
   throw in a lambda as an error `cil` cannot tell from any other.

   **What it bought, measured:** one row. `words.Max(w => w.Length)` answers 7, agreeing with
   the program's own `longestWord` and with sharpdbg. The catch rule refused nothing in the
   corpus, because no row throws under a `catch` yet; a scenario that does would be its live
   check. Every other opcode the decoder names now has an arm, so the interpreter's catch-all
   is gone and an opcode added without one is a compile error.

9. **`String._firstChar` from the text in hand?** Raised 2026-09-25 (Mac) by the call on a
   lambda parameter. `memory.rs` answers a live string's `_stringLength` as a pure function of
   the text the engine already holds, because ICorDebug will not read a string's internals
   (`GetFieldValue` on `_firstChar` answers `E_INVALIDARG`). `String.StartsWith(char)` is
   plain IL — `Length != 0 && _firstChar == value` — and stops exactly there, so
   `p.Name.StartsWith('B')` is refused today. Answering `_firstChar` the same way (the first
   UTF-16 unit of the text, `'\0'` when empty) is the same rule as `_stringLength`, one
   field, no allocation and no write. **Not taken**, because it is a rule about what the
   engine may synthesise from a value it holds, which is this section's question, not the
   increment's. What it would *not* buy, measured the same day: `StartsWith(string)`,
   `Contains`, `Equals`, `IndexOf` and `EndsWith(char)` stop at the address of a field of a
   *built* string (`ldflda` on a `Value::Str`, an interpreter limit) or at an `Unsafe`
   placeholder, and `ToUpper` at a field store into the live `CultureInfo`; each is its own
   question.

   **Taken 2026-09-28 (Mac), by the user: yes.** `_firstChar` is answered from the text in
   hand under the same rule as `_stringLength` (`memory.rs`, `StringField`): the first UTF-16
   code unit, `'\0'` for the empty string, one field, no allocation, no write, and for a
   string the evaluation built as well as a live one. `p.Name.StartsWith('B')` answers
   `true` and `people.FindIndex(p => p.Name.StartsWith('C'))` answers 2, the program's own
   local. **What came with it, same day:** the *address* of a live string's first character
   (`ldflda _firstChar` then `conv.u`, which every span over a string starts from) is no
   longer asked of `GetFieldValue` -- which refuses a string's internals and surfaced as a
   bare `E_INVALIDARG` -- but computed as the object's address plus the offset
   `ICorDebugProcess5::GetArrayLayout` gives for a string's first element (the runtime
   answers a string as an array of `char`, `dacdbiimpl.cpp`). So `StartsWith(string)` with a
   *live* argument now reaches the ordinal compare and stops at
   `RuntimeHelpers.IsReferenceOrContainsReferences<T>`, a JIT placeholder, refused by name;
   answering that one would be a new intrinsic and a question for this section, not asked
   yet. With a *literal* argument it still stops at the built-string address, unchanged.

10. **Func-eval, the second slice: getters and calls. Designed 2026-10-19; steps 1 and 2 built the
   same evening (below, "Built 2026-10-19"); step 3 built late the same night, as escalation
   (below, "Built ... step 3"), with its one sub-case -- a call proved to write -- awaiting the
   user; step 4 (rendering) built 2026-10-20 (below, "Built ... step 4"); step 5 (writes, and
   the struct values a made call takes) built the same day (below, "Built ... step 5"); the
   user's two decisions of 2026-10-20 -- writing calls, and breakpoint conditions as requests --
   built the same day (below, "Built ... the user's two decisions"); and the bugs those two
   slices found, fixed the same day (below, "Built ... the bugs the two slices found"); a
   user-defined conversion in a set, a struct in place boxed for an object parameter, logpoint
   holes rendered, and a program `Type` compared with a type handle, 2026-10-24 (below, "Built
   2026-10-24").**
   Question 3's setting governs these too (the user's decision covers both halves), and the
   first slice built everything they share: the setting, `EvalContext`, the primitive
   (`Controller::func_eval`: freeze, pump, skip nested stops, timeout, gentle then rude
   abort, frames re-walked), the lazy node and its expansion. What it did not need, and
   these do, is a way to hand a func-eval's *result* back into an evaluation in progress.

   **The mechanism: replay, not re-entry.** An initializer's result is a side effect, so
   the session could run it and ask again from the top. A call's result is a value the
   interpreter needs in the middle of its loop, and two things forbid running the eval
   there: the interpreter holds `ICorDebugValue`s that the eval's `Continue` neuters
   (everything but strong handles), and it runs inside a closure that borrows the stop
   while the pump needs the controller. So the same shape as the first slice, one step
   further: the interpreter's `call_out` (and the other refusal sites below) records the
   call it could not make -- method, type arguments, arguments as live debuggee values or
   primitives -- into the request's watch and refuses; the session runs that call as a
   func-eval (`CallParameterizedFunction`, receiver and arguments converted to strong
   handles before the `Continue`), keeps the result as a strong handle in a per-request
   memo keyed by *ordinal* (the n-th call the evaluation made), and runs the evaluation
   again; this time `call_out` answers the n-th call from the memo. Interpretation is
   deterministic and side-effect free, so the n-th call of the replay is the n-th call of
   the first run; `call_out` checks the method and argument count against the memo entry
   and refuses on a mismatch rather than trusting it. A call whose argument is an object
   the *interpreter* built (section 8 question 8's heap) cannot be passed to the debuggee
   and stays refused, by name. Cost: an expression with n calls runs n+1 times, each up to
   the next call; n is small in every corpus row seen, and the interpretation is the cheap
   part next to a func-eval.

   **Which refusals become func-evals, in this order** (safest and most self-contained
   first; count each with `difftest/tools/survey_evaluator_gaps.py` on a fresh archive
   before building, since every milestone moves them):
   1. **JIT placeholders** (`eval/memory.rs`, `jit_placeholder`):
      `RuntimeHelpers.IsBitwiseEquatable<T>`, `IsReferenceOrContainsReferences<T>`, the
      `Unsafe` family. Func-eval the placeholder *itself*: generic arguments only, no
      receiver, no state, and the JIT's own answer is by definition the right one. This is
      what stops `System.Array.IndexOf(words, words[1])` and `StartsWith` with a live
      argument today, and it exercises the memo with no handles at all.
   2. **`call_out`** (`eval/memory.rs`): a method with no IL body (an `InternalCall`, an
      FCall, a P/Invoke): "'{name}' has no IL body to interpret, and running it would be a
      func-eval". Receiver and arguments are debuggee values or primitives
      (`ICorDebugEval::CreateValue`), so this is the first slice that needs the
      handle conversion.
   3. **A property the binder or the chain walk refuses outright**: "it is a property or
      method, and those are Phase 3" (`eval/mod.rs`, a static property on a type the walk
      reaches but the binder does not), and the indexer refusal "goes through its indexer,
      a property (get_Item), which is a func-eval and Phase 3" (`values.rs`). The getter is
      *interpreted* first, as `getter.rs` does today, and func-evaled only where the
      interpretation refuses: the no-side-effect path stays the primary one, and a
      func-eval answers only what interpretation cannot.
   4. **Rendering**: `ToString()` overrides, a `DebuggerDisplay` fragment that needs a
      call, `DebuggerTypeProxy` construction (`values.rs`, `collections.rs`),
      `Exception.Message` where only `_message` is read. These run during a Locals listing,
      which is never a request: under `onRequest` each becomes a lazy row (the first
      slice's `Node::Lazy` with a call to replay instead of an initializer), under
      `always` it runs.
   5. **Writes**: `setVariable`/`setExpression` through a property setter ("assigning to it
      runs its setter, which is a func-eval") and a string assignment
      (`ICorDebugEval::NewString`). A set is the user's explicit act, so it runs under
      `onRequest` as well as `always`, never under `never`.

   **Also in that slice.** `Debugger.NotifyOfCrossThreadDependency`: enable
   `ICorDebugProcess3::SetEnableCustomNotification` for CoreLib's
   `Debugger+CrossThreadDependencyNotification` during an eval and abort on it, as
   netcoredbg does (a getter that waits on another thread -- `Task.Result` -- deadlocks
   against the freeze otherwise, and costs the full timeout); the refusal says the
   evaluation needs other threads to run, Visual Studio's wording of the same offer.
   **Breakpoint conditions and logpoints**: the first slice never func-evals for them (no
   watch is open), but nothing structural forbids it -- `bookkeeping` runs on the
   controller thread after the callback has returned, so the `Continue` there is the
   controller's, exactly as at a user's stop. Whether a condition is "implicit" (so
   `onRequest` refuses it) or the user's own request (so it runs) is the user's question,
   not yet asked; Visual Studio runs it.
   **Decided 2026-10-20 by the user: a breakpoint condition is the user's own request.**
   Under `onRequest` and `always` it may make calls (the replay, escalation, the
   cross-thread wall, the timeout and abort, all as for a `repl` evaluate); under `never` it
   makes none, as today. Not asked separately, and taken by the same reasoning (the user
   typed it): a logpoint's `{expr}` holes follow the condition's rule -- the user may say
   otherwise. A condition runs at every hit, so its calls are paid at every hit: the
   timeout must stop a slow one from stalling the program's every pass, and a refusal still
   stops at the breakpoint with its message, as an unreadable condition does today.
   **Built the same day** (below, "Built ... the user's two decisions").

   **Built 2026-10-19 (evening, linux-x64): steps 1 and 2, and the replay under them.**

   *Counted first* (`survey_evaluator_gaps.py --walls`, new: every hexdbg answer in an archive
   that names a call the interpreter could not make, by method; `captures-linux-x64` as
   re-dumped at 19:59Z on `87909d7`). Default arm: **placeholders 310 rows** --
   `Unsafe.AsPointer` 286 (the `$exception`/`Delegate` getters `StackTrace`, `Source`,
   `TargetSite`, `SerializationStackTraceString`, `Method`), `GetMethodTable` 10 (body calls
   itself; `GetType()`, the LINQ span fast path), `GetArrayDataReference` 9, `Unsafe.Add` 2,
   `IsBitwiseEquatable` 2, `IsReferenceOrContainsReferences` 1; **no IL body 89** --
   `Exception.IsImmutableAgileException` 69 (`Data`), `Monitor.TryEnter_FastPath` 9,
   `RuntimeHelpers.TryGetHashCode` 6, `CurrentManagedThreadId` 4, `Thread.SleepInternal` 1.
   The always arm (six scenarios): placeholders 278 (all `AsPointer`), no IL body 120
   (`IsImmutableAgileException` 67, `TryEnter_FastPath` 28, `CompareString` 12,
   `TryGetHashCode` 12, `SleepInternal` 1). **The count overturned the design's premise for
   step 1**: 297 of the 310 placeholder rows are placeholders that take or return a managed
   pointer, which no func-eval can stand in for (below).

   *The mechanism, as designed.* `cil`: `Memory::call_out` now takes the call's
   instantiation and returns `Made` (a value, none for `void`, or an exception thrown *at the
   call site*, so a `finally` in the interpreted caller runs and a `catch` is the catch rule's);
   `Memory::placeholder_call` is offered every placeholder -- a throwing body and a body that
   calls itself -- before it is refused, and "not made" refuses with the old sentence.
   `funceval.rs`: the n-th call a run could not make is recorded as a `Call` -- the function,
   class then method type arguments, the receiver and arguments as **strong handles**
   (`ICorDebugHeapValue2::CreateHandle`, made at record time, before any `Continue`) or a
   primitive's bytes, and a **pinned** handle on every object the run took an address inside
   when a pointer is among the arguments (the interpreter's `fixed` pins nothing in the
   program; a GC during the call would move the string under `CompareString`). The session
   (`with_initializers`, renamed in spirit, not in name) makes it with
   `CallParameterizedFunction` through the first slice's `func_eval` (freeze, pump, skip
   nested stops, timeout, gentle then rude abort, re-walk), keeps the `Answer` -- a strong
   handle on an object (`GetResult`'s own handle, or one made), a primitive's bytes read at
   once (a non-handle value is neutered by the next `Continue`), the exception's handle and
   type, or the failure's sentence -- in the request's memo at its ordinal, and runs the
   evaluation again. `next_call` answers the n-th call of the replay from the memo when the
   method (`(module, token)`) and the argument count match, and refuses otherwise with a
   sentence naming both calls. **One call per round**: a listing goes on past a refused row,
   so a run's second recorded call may be another row's, and once the first is answered its
   row can make a call *before* that one; one per round keeps ordinals true by
   construction. A type initializer run between rounds forgets the memo (the program it was
   read from is gone). At most 16 calls a request. Handles live for the request
   (`ReplayGuard`, dropped after the answer is rendered); an answer's *parts*, read again on
   expansion, replay their calls in their own request.

   *The setting, exactly as the first slice.* `never`: no replay is open, every sentence is
   the old one, byte for byte (`tests/funceval_calls.rs` asserts one). `onRequest`: an
   implicit read records the call and offers a lazy node naming it (`<not evaluated: this
   needs a call to 'X' run in the program; expand to run it>`; a property row likewise); the
   expansion or a `repl` evaluate runs it; and **the parts of a value the user asked for are
   the same request** (`ValueTable::authorise`: a `repl` result, an expanded lazy node, and
   every path under them, list under `Run`) -- without it, expanding an object a call
   returned would replay the call under `Offer` and fail. `always`: made. A call is recorded
   only inside a `with_calls` scope -- an evaluation, a property row's getter, a node's value
   read again -- so **rendering never makes one** (a `DebuggerDisplay` fragment or a view is
   step 4). Breakpoint conditions and logpoints have no watch and no replay: refused as
   before, in every mode (a test).

   *Step 1, placeholders: what is made, what cannot be.* Made: `IsBitwiseEquatable<T>`,
   `IsReferenceOrContainsReferences<T>` (no arguments; run in the program, the placeholder
   is compiled with the body its IL stands in for, and answers), and
   `GetMethodTable(object)` (a `MethodTable*` comes back as a pointer value; ICorDebug
   presents it as a reference value, read with `GetValue`). **Refused by name, with the
   reason appended** (`...; it is not run in the program instead: ...`): a **managed-pointer
   argument** the interpretation holds (`Unsafe.AsPointer(ref T)`, `Unsafe.Add(ref T, int)`)
   -- nothing in ICorDebug makes a byref to an interpreter's frame -- and a **byref return**
   (`MemoryMarshal.GetArrayDataReference`, `Unsafe.Add`): a func-eval cannot hand one back.
   That is the 297 rows: the design's "func-eval the placeholder itself" holds only for
   placeholders with no pointer in or out. Now answering: **`System.Array.IndexOf(words,
   words[1])` = 1** (sharpdbg's answer; netcoredbg `error: 0xADDR`). Moved to the next wall:
   `List<int>.Contains` past `IsBitwiseEquatable<int>` to `GetArrayDataReference`;
   `StartsWith(p.Home.City)` past `IsReferenceOrContainsReferences` to `Unsafe.Add`;
   `GetType()` and the LINQ span fast path past `GetMethodTable` to "reading a field through
   an unmanaged pointer is not implemented" -- CoreLib's own IL reading the runtime's
   `MethodTable` struct, unfinished interpreter work rather than a rule.

   *Step 2, no IL body: confirmed per candidate.* `Interop.Globalization.CompareString` is a
   blittable `DllImport` (no IL) handed two `char*` into the program's strings: **made**,
   strings pinned, and `slist[str[k]]` answers in all twelve spellings, **48 rows now agreeing
   with all three oracle arms** under `always`. `ICorDebugEval::CreateValue` makes nothing
   past `R8` ("we don't support IntPtr and UIntPtr types as arguments here",
   `CordbEval::CreateValueForType`), so a native int or pointer goes as the `I8` it is on a
   64-bit process (measured only by its result: `CompareString` answers right). `RuntimeHelpers.TryGetHashCode`
   (FCall): made where the argument is a program object (`dictmsmi[myStrings[k]]`, then
   stopped at an older wall: the `MyInt` struct result is not rendered), refused where it is
   the interpreter's box of a struct key (`dictmims`, `ValueType.GetHashCode` on a copy).
   `Environment.CurrentManagedThreadId` where the thread has no `Thread` object: made (the
   FCall knows the id), and the LINQ iterator then stops as a built intermediate.
   `Thread.SleepInternal` (`TestTimeOut()`): made, aborted at `funcEvalTimeoutMs` as
   netcoredbg's is. `Exception.IsImmutableAgileException`: made, and `Data`'s getter then
   stores into the exception (`_data ??= ...`), which the interpreter refuses -- the call
   bought nothing (69 rows). **`Monitor.TryEnter_FastPath` is refused by name, not made**: it
   is a no-IL call, but a lock taken by a call made alone stays held by the evaluating thread
   if the interpretation stops before the body that releases it, and every other thread that
   wants it then waits forever; `Monitor` and `Lock` are refused as a class. An argument the
   interpreter built -- a string, a heap object, a struct copy, a lambda, a runtime handle,
   a managed pointer -- is refused by name, as designed.

   *Measured with the corpus written for it* (`corpus/FuncEval`'s appended `Calls`: `abs`
   and `memset` from the C library, a P/Invoke to a library that does not exist): two calls in
   one evaluation (`AbsSum`) answered from the memo while the next is made; a call that
   throws (`DllNotFoundException`) thrown at the call site, through a `finally`, and refused
   by the catch rule under a `catch`; **the mismatch, live**: `Calls.Mismatch(holder)` makes
   `memset` on `holder.Field` the first time, the replay reads the zero it wrote, takes the
   other branch, and its call number 1 is `abs` where the memo's is `memset` -- refused,
   naming both. That is the replay's one real hazard, and it is a call with a side effect on
   what the interpretation read *before* it; the ordinal check catches it rather than
   answering `abs` with `memset`'s result. (Since 2026-11-01 the replay checks its reads and
   refuses this one earlier, at the read of `holder.Field`; the ordinal check catches only
   the hazard that changes the control flow, and Jellyfin found one that does not -- the
   entry "found on Jellyfin the same day: LINQ over a dictionary ..." below.)

   **What steps 1 and 2 taught, which changes the plan for 3-5:**
   - *The leaf is usually the wrong call to make.* Most walls are a placeholder with a
     pointer in or out, a lock, or a call followed by a store into the program -- none of
     which a leaf func-eval can serve. The call to make is the **nearest enclosing frame
     whose receiver and arguments are all program values**: `Exception.StackTrace`,
     `String.get_Chars`, `List<T>.Contains`, `SR.GetResourceString` (the lock), `Exception.Data`
     (the store), `Object.GetType()` (the `MethodTable` walk). So step 3 should be
     **escalation**, not only "a property the binder refuses outright": on a refusal the
     replay records the innermost interpreted frame it can hand to the program and makes that,
     answering the frame's return as `Made`. The memo, the ordinal check and the handles carry
     over unchanged; the record moves up the interpreter's frame stack.
   - *A getter that writes is the user's question, not the engine's.* `Exception.Data`
     (`_data ??= ...`) and `Delegate.Method` (a cache field) are exactly netcoredbg#238: made
     whole they answer and mutate the program. `always` says "run program code"; whether that
     includes a getter the interpreter has *proved* writes should be asked before step 3
     makes them.
   - *An offer cannot promise.* Under `onRequest` a call is offered before the run knows what
     follows it, so `Data`'s offer expands to a store refusal and `GetType()`'s to the
     unmanaged-pointer wall. Escalation would turn most of these into real answers; until
     then the offer is honest about the call and silent about the next wall.
   - *Rendering stayed out by scope, not by luck* (`with_calls`): step 4 enables it per
     rendering site, with a lazy row under `onRequest`, and inherits the one-per-round
     ordinal rule -- a listing is where several rows' calls interleave.
   - *Writes (step 5)* need `NewString`/`CreateValue` the way calls needed them here: the
     `I8` rule for native ints and the pinning of interior pointers are already in place.

   **Built 2026-10-19 (late night, linux-x64): step 3, as escalation.**

   *Counted first* (`survey_evaluator_gaps.py --walls`, extended with step 3's walls, on
   `captures-linux-x64` as re-dumped at 22:06Z on `d04430b`). **The two outright refusals the
   design named for step 3 answer no row at all**: "it is a property or method, and those are
   Phase 3" 0, "goes through its indexer, a property (get_Item)" 0, in either arm (M2 and M4
   closed them; what is left behind the first is a method group named as a value or a generic
   type named without arguments, which C# refuses too). Step 3's real targets are the walls a
   leaf call cannot be made past. Always arm: a placeholder not made **289** (`AsPointer` 287,
   `Unsafe.Add` 2), a no-IL call not made **34** (`Monitor.TryEnter_FastPath` 28,
   `TryGetHashCode` on the interpreter's box 6), a store into the program **69**, a field read
   through an unmanaged pointer (the `MethodTable*` wall) **10**, the catch rule 1,
   `GetArrayDataReference` 1 -- 404 rows. Default arm: placeholders 288, no-IL 9, stores 50,
   `GetArrayDataReference` 9, catch rule 1, and 93 offers (step 2's).

   *The rule, as built* (**the frame taken changed on 2026-12-10: the outermost eligible one,
   not the nearest -- the entry "Taken 2026-12-10: outermost escalation" below; the offering
   order described here is unchanged**). `cil` offers every interpreted frame a refusal passes through to the
   implementation (`Memory::escalate`), **innermost first**, with the frame's own instantiation
   and the arguments it was entered with (kept at entry, `Memory::enter_frame`); the first
   frame the engine takes is the nearest enclosing one it can make, and the refusal is left as
   it is -- the call is made between runs, as at the leaf. Offered: a refusal (`Refused`), work
   not done (`Unsupported`), the engine's own refusal (`Memory`). Not offered: a throw (an
   answer), `Invalid` (this crate misreading IL, which must stay visible), `Budget` (the frame
   running when a budget ran out says nothing about which call would answer); under the catch
   rule only the catching frame and its callers (a frame inside the `try` would throw the same
   exception in the program). A `newobj` on a class constructor is a frame too
   (`Shape::NewObject`): what is made is the allocation and the constructor together,
   `ICorDebugEval2::NewParameterizedObject`, and its answer is the new object.

   **Eligible** (`DebuggeeMemory::plan_escalation`, over step 2's `plan_call`): the receiver
   and every argument are the program's own values -- an object the program holds (or one an
   earlier made call returned), null, or a number at a primitive or enum parameter. **Not
   eligible, and why**: an object, array or box the interpreter built (section 8 question 8)
   exists nowhere in the program; so does a string it built, `ldstr` literals included
   (making one is `NewString`, step 5); a struct copy, and so every value-type receiver, which
   arrives as a managed pointer into the interpreter's frames; a lambda the expression wrote;
   a runtime handle; a managed pointer. A method of `Monitor` or `Lock` (a lock taken alone);
   a method that returns a byref, or a struct (`GetResult` hands back nothing a strong handle
   holds -- since 2026-11-02 only a ref struct, a hardware vector, or a struct a method with
   no IL body returns: the entry "a struct a call made in the program returns" below);
   `String.FastAllocateString` (an empty string for the interpreted body to fill,
   which the interpreter cannot write into: refused at the leaf so that the call that fills
   it is made instead -- `$exception.StackTrace` measured it). Not taken, though eligible:
   when this round already has a call waiting (one call a round, as at the leaf), when a
   static read waits on a type initializer (the session runs it first), and when the
   evaluation is **settled** -- a made call failed or timed out, a replay's call was not the
   memo's, the cross-thread wall was reached, or a writing call was refused -- since a frame
   enclosing those would fail the same way.

   *The memo carries over.* A frame is entered at the ordinal the run had reached (its mark);
   every call made inside it in earlier runs is dropped when its answer arrives
   (`funceval::remember_frame`), and the replay answers it at entry -- before its body runs --
   when the memo's next entry is that frame: the same method, the same shape, the same
   instantiation by name, the same primitives, and the same objects by the address each has
   *now* (a made call may move them; the entry keeps strong handles on its arguments for
   that). The ordinal check is unchanged.

   *Where no frame can be made*, the last frame offered (the one the interpretation started
   in) says so: `...; and 'X', the call it was reached from, cannot be made in the program in
   its place: <why>`. Under `never` nothing is offered and every sentence is the old one.

   **The writing call: refused by name, and the user's to decide.** A store into the
   program's own memory (a field, a static, an element, through an unmanaged pointer) that the
   interpreter reached is remembered; the nearest enclosing frame that would otherwise have
   been made is then refused by name, `'X' writes to the program (a store to 'F'), so it is
   not run in the program in the evaluation's place: whether a call that writes to the
   program may be made is not decided`, under `always` and `onRequest` alike, and no outer
   frame is offered. **Decided 2026-10-20 by the user (superseding "awaiting" here): yes
   under `always`, and under `onRequest` a lazy node naming the call, whose expansion (or a
   `repl` evaluate) makes it; `never` makes none.** Built the same day (below, "Built ... the
   user's two decisions"): the refusal described here is gone. The question was whether `always` may make a call the
   interpreter has *proved* writes -- `Exception.Data` (`_data`), `Exception.TargetSite`
   (`_exceptionMethod`, and so `Source`), `Dictionary.Keys`/`Values` (`_keys`, `_values`),
   `SortedDictionary`'s and `SortedList`'s the same (netcoredbg#238's class). A store into an
   object an escalated `newobj` of this request made is not counted (nothing the program holds
   reaches it). **What "proved" does not cover**: a frame made whole whose store lies *after*
   a wall it is escalated over is not seen to write. Nearest-first makes this rare in the
   corpus -- `TargetSite`'s wall is inside `GetExceptionMethodFromStackTrace`, which is made,
   and the store after it is then reached and refused -- but it is not excluded.

   *The cross-thread dependency.* `Debugger.NotifyOfCrossThreadDependency`, which CoreLib
   calls before it waits on another thread: interpreted, the call is refused where it is
   reached, in Visual Studio's words ("the function evaluation requires all threads to run")
   and finally (`FuncEval.Cached.Never.Result`, 28 ms, nothing run); made in the program, the
   session enables `ICorDebugProcess3::SetEnableCustomNotification` for
   `Debugger+CrossThreadDependencyNotification` during every evaluation (netcoredbg's
   `EvalWaiter`, MIT) and aborts on the notification. **Measured**
   (`tests/funceval_crossthread.rs`, `Escalation.ResultAfterLock(Cached.Never)`: a lock, so
   the method is made whole, then `Task.Result` on a task nothing completes): aborted in
   **0.54 s**, the thread back where it stopped; with the notification ignored, **11.0 s**
   -- the timeout, then a gentle and a rude abort both refused for a thread blocked in the
   runtime's wait, and the thread left elsewhere (the stop's locals gone).

   *What the formerly refused classes answer now* (under `always`; `onRequest` offers the
   call named below, and its expansion answers the same):
   - **`Exception.StackTrace`, `SerializationStackTraceString`** (the `Unsafe.AsPointer`
     wall, 287 rows): answered, agreeing with both oracles. `new StackTrace(this, true)` is
     made whole (`NewParameterizedObject`: its arguments are the program's exception and a
     bool), a `StringBuilder` likewise, the `SR` resource properties behind `Monitor`'s lock,
     `ShowInStackTrace`, then `StackTrace.ToString(format, sb)` -- and the getter's own
     concatenation is interpreted. Two things this needed: `String.FastAllocateString`
     refused at the leaf (made alone it handed back an empty string for the interpreted body
     to fill), and a string's `_stringLength` read from the runtime (`GetLength`), since the
     text stops at U+0000 -- an older bug, found here on that all-zero string, which read as
     length 0 and threw `ArgumentOutOfRangeException` where the program would not.
     **The request's call budget went from 16 to 64**: an exception's listing measured 28
     calls in 357 ms; at 16 its last rows stopped mid-way at whatever wall the budget left
     them on.
   - **`Exception.Message`** behind `SR`'s lock: answered (`Exception of type ... was
     thrown.`), agreeing with both oracles.
   - **`Exception.Data`, `TargetSite`, `Source`, `Delegate.Method`; `Dictionary.Keys` and
     `Values` and the sorted collections' the same**: refused by name as writing calls
     (above). Nearest-first is what *proves* most of these: `TargetSite`'s wall is inside
     `GetExceptionMethodFromStackTrace`, which is made, and the interpreter then reaches the
     `_exceptionMethod` store; `Delegate.Method`'s is inside `FindMethodHandle`, then the
     `_methodBase` store in `GetMethodImpl`.
   - **The lock** (`Monitor.TryEnter_FastPath`, 28 rows): every one in the corpus was `SR`'s
     resource lookup building an exception's message; the generated `SR` property (static, no
     arguments) is made, and the lookups now throw what the program throws --
     `dict[7]`, `dictis[5]`: `KeyNotFoundException`, agreeing with both oracles by value
     (hexdbg's refusal transport, section 8 question 4).
   - **The catch rule**: `youngest.AgePer(0)` and `Calls.Caught()` make the catching call and
     answer the program's own handler's value (-1).
   - **`List<int>.Contains`** (`GetArrayDataReference`, a byref return): `Array.IndexOf<int>`
     made, `nums.Contains(9)` true, agreeing with both oracles. The LINQ lambdas over
     strings: `people.FindIndex(p => p.Initial == 'C')` 2 (`String.get_Chars` made),
     `people.Exists(p => p.Name.StartsWith(p.Home.City))` false -- both sharpdbg's answers;
     netcoredbg cannot parse a lambda.
   - **User calls**: `s.WordCount(...)` (an extension method that reaches a JIT placeholder)
     answers in all nine spellings, agreeing with both oracles; `TestVoidReturn()` "has no
     value", as netcoredbg.
   - **Still refused, now saying why no enclosing call could be made**: a string literal
     argument (`dict["c"]`, `byName["unit"]`, `indexAsString[..., "x"]`: making one is
     `NewString`, step 5), a struct key copied for `TryGetHashCode` (`dictmims`), a struct
     receiver held in place (`point.ToString()`), a lambda the expression wrote, `Span`'s
     byref `get_Item`.
   - **A new wall the escalation exposed** (9 rows, `linq`): `Object.GetType()` is now made
     whole, and `Enumerable`'s span fast path compares the `RuntimeType` it returns with a
     `typeof(...)` the interpreter holds as a type handle -- "comparing an object reference
     with a type handle". Type identity between a program `Type` and the interpreter's is a
     hook the interpreter does not have; follow-up, not done.
   - **A side effect C# would not have had** (`1 + TestVoidReturn()`): the binder evaluates
     an operator's operands before typing them, so the void call is made (it prints) and the
     expression refused only then; under `onRequest` it is offered. Follow-up: type a void
     operand first.
   The outright refusals (property via the binder or the chain walk, the Phase 1 indexer)
   answer no corpus row and are unchanged: what reaches them is a method group or a generic
   type named without its arguments, which C# refuses as well.

   *A listing's later rows.* One call is recorded a round, so in an `onRequest` listing the
   first row that needs an escalated call takes the round; the rows after it now **name** the
   nearest enclosing call they need all the same (the leaf calls' rows always did) and are
   offered, instead of showing the raw wall; once a frame is taken or named, no outer one is
   offered (`635dee5`, measured on `$exception`'s `StackTrace`, `Source`, `Message` rows).

   *Tests.* `cargo test` 283 -> **297**: cil +5 (`tests/interpret.rs`: the nearest frame
   taken and answered at entry, an ineligible frame passed over, nothing offered without a
   mark or for a throw, a store settles, the catch floor), funceval unit +1 (a frame's answer
   replaces the calls inside it), `tests/funceval_escalation.rs` +7 (nearest call; the offer
   names it; every row of a listing offered; an ineligible call refused by name and `never` word for word; the writing call
   refused in both modes with the program unchanged; the cross-thread wall interpreted; the
   exception getters), `tests/funceval_crossthread.rs` +1 (the measurement above);
   `tests/funceval_calls.rs` updated where step 3 now answers (`nums.Contains`, `dictis[5]`,
   `Calls.Caught()`). `corpus/FuncEval` gains `Escalation`, `Box`, `Cache`, `Cached`,
   appended. vscode-smoke 90 -> **92** (the escalated offer and its expansion through VS
   Code).

   *difftest* (difftest/README.md has the classes): eleven scenarios moved, each class recorded
   once per arm; `func_eval_reach.py` adds the always arm to `nc-extensionmethods` (nine
   scenarios). **258 rows now agree with both oracles under `always`** against the 22:06Z
   archive (the exception scenarios 200, `nc-extensionmethods` 36, `graphs` 12, `linq` 8,
   `nc-evaluate` 2). Whole suite on `7138a58`: 41 of 41 green.

   **What step 3 leaves, for the next pass:** the user's answer on writing calls; type identity
   between a `Type` the program returned and one the interpreter holds (9 `linq` rows); typing
   a void operand before its call is made; a string or a struct the interpretation built as an
   argument (`NewString`/`CreateValue`, step 5's machinery); rendering (step 4).

   **Built 2026-10-20 (linux-x64): step 4, rendering** (`engine/src/render.rs`, `display.rs`,
   `values.rs`, `session.rs`; `tests/funceval_rendering.rs`).

   *Counted first.* Rendering never refused before this step -- a presentation that needed
   code fell back to `{Ns.Type}` (or, for an exception, to `_message`) without a word -- so
   `--walls` has nothing to count. `survey_evaluator_gaps.py --rendering` (new) counts where
   an oracle that runs the code shows something hexdbg does not, on `captures-linux-x64` as
   re-dumped at 01:27Z on the step 3 engine: default arm, **39** values shown `{Ns.Type}`
   where sharpdbg summarises (`nc-variables` 15 ToString overrides, `nc-evalarraysindexers`
   10 dictionary items, `generics` 4, `display` 3, `views` 3, `collections` 2, `members`,
   `shapes`, `usings` 1 each), **58** exception values (sharpdbg shows their `ToString`),
   **15** `exceptionInfo` messages absent where sharpdbg reads `Message` (`new Exception()`);
   the always arm, 11, 58 and the same 15.

   *The rule, as built.* `values::variable` is the one place a value is rendered *for a
   client*; it opens a rendering scope (`funceval::as_rendering`), and only inside one does
   `describe` run code for a presentation -- every other `describe` (a type name in a binder's
   message, a logpoint's text, a breakpoint condition) renders as before, so none can record a
   call in the middle of an evaluation. The code runs inside `funceval::rendering_code`, a
   read a call may serve. It is **interpreted first** (`getter::interpret`, the property row's
   machinery generalised to any parameterless method): most of it answers with nothing run in
   the program. Where the interpretation refuses, escalation records the nearest enclosing call
   that takes only program values (step 3, unchanged), and the setting decides:
   - `never`: none of this; the output is the engine's before step 4 (`funceval::rendering`
     is false, `proxy_for` answers none, `exception_message` reads `_message`).
   - `onRequest`: a listing or a watch is never a request, so a value whose presentation
     recorded or named a call is **offered by name** -- the first slice's `Node::Lazy` over the
     value's own path, `<not evaluated: this needs a call to 'X' run in the program; expand to
     run it>`, the type kept -- and its expansion (a request) reads the path again with the
     call made. What interprets alone is shown.
   - `always`: made, in the listing's own replay -- a listing is one request, its rows' calls
     interleave in one ordinal sequence, one call a round, as for an evaluation.

   **Which `ToString`.** Only a **user-visible override**: declared by the value's type or a
   base below `System.Object`/`System.ValueType`, virtual and not `newslot` (an override, not a
   method sharing the name), instance, no parameters, returning `string`; the most derived one,
   which virtual dispatch would run (`getter::to_string_override`). `Object.ToString` and
   `ValueType.ToString` never: they answer the type's name, which `{Ns.Type}` already shows.
   That is Visual Studio's rule and sharpdbg's (`TypeOverridesToString`, read in `refs/`:
   virtual, not newslot, no parameters, anywhere below `Object`); **netcoredbg calls no
   `ToString`** (its `refs/` source has no such call). Three choices are hexdbg's own:
   - **A `[DebuggerDisplay]` takes precedence** (Visual Studio's order and sharpdbg's), and a
     known collection's view before either; a type hexdbg renders itself (primitives,
     strings, enums, `decimal`, `Nullable`, arrays) never reaches it.
   - **Braces**: `{text}`, as Visual Studio shows a `ToString` -- a summary the debugger
     computed, told apart from a string (quoted) and from a display (as written). sharpdbg
     shows the bare text, so every such row differs from it by the braces.
   - **Not an exception.** `Exception.ToString` is the type, message and whole stack trace on
     many lines; the message is already shown three times (the `Message` row, `exceptionInfo`,
     the stop's description), and Visual Studio shows an exception's message, not its
     `ToString`. sharpdbg shows the `ToString` (the 58 rows above stay as they were).
   A struct's override is interpreted but never *made*: a struct the program holds in place
   has no address a strong handle could keep across the call (step 3's rule), so where the
   interpretation refuses (`Generics.Point`'s `$"({X},{Y})"`, `ValueTuple`, `DateTime`) the
   default rendering stands, with no offer, since nothing could be made.

   **`[DebuggerDisplay]` members.** A fragment naming a property with a body or a method spelt
   `Name()` (parameterless) is interpreted (`getter::display_member`, over the value's type
   hierarchy, generic bases included) instead of abandoning the display; a member path may run
   through one (`Inner.Sum`). A getter that throws is the program's answer and takes the
   fragment's place as `<error: ...>`, as a null on the path does; anything this evaluator
   cannot do still abandons the whole display, as before. A fragment with arguments or an
   operator is unchanged (abandoned): not this step. *(Built 2026-10-24: evaluated as a C#
   expression with the value as `this`, under these rules -- "Built 2026-10-24 ... display
   fragments", below.)*

   **`[DebuggerTypeProxy]`.** The attribute on the type or the nearest base (`Inherited`),
   its type resolved by name (nested types by `+`, the declaring module first, then every
   loaded one), a constructor of one argument, a generic proxy taking the declaring level's
   type arguments (`ICollectionDebugView<T>` on `LinkedList<T>`). **A class only, and only
   where no collection view applies** -- the views stay the primary path. Construction is a
   call the renderer makes itself (`funceval::engine_call`, `NewParameterizedObject` with the
   value): it takes an ordinal in the replay like any other, and a store into the proxy is not
   a write to the program (`made_objects` counts it). Made: the expansion is the proxy's
   **public** members (Visual Studio's rule and sharpdbg's; its private state is how it
   computes the view), then `Raw View` with the object's own. Offered (`onRequest`,
   implicitly): the raw members exactly as before and one lazy row, `Proxy View`, naming the
   constructor; its expansion makes the proxy and answers it as one child. Failed (the
   constructor threw): the raw members and a `Proxy View` row saying so -- sharpdbg instead
   shows the thrown exception's members as the value's. A path through a proxy is
   `Source::Proxy`, which re-makes it through the replay when a child is read again. A
   proxied object's `namedVariables` is no longer promised: what its expansion lists depends
   on whether the proxy is made.

   **`Exception.Message`.** `exceptionInfo` (and the description quoting the message) now reads
   the `Message` property, at the request, on the stopped thread (`render::exception_message`):
   interpreted, so a type that overrides it answers as the program would, and a null `_message`
   gets the getter's own default -- which needs `SR`'s resource lookup and its lock, so under
   `always` the `SR` property is made. A client asks for `exceptionInfo` at every exception
   stop by itself, so it is an implicit read: under `onRequest` the property is interpreted
   with no call and `_message` kept wherever it would need one; under `never`, `_message`. The
   stop's own event text is unchanged (it is written in the callback, where nothing runs).

   **The writing call** (step 3's open question) is refused by name in a value's place, both
   modes: `<not evaluated: 'FuncEval.Caching.ToString' writes to the program (a store to
   'FuncEval.Caching._text'), so it is not run in the program in the evaluation's place:
   whether a call that writes to the program may be made is not decided>`; in a display, in
   the fragment's place. Never a silent fallback: the user's question is visible where it
   bites. *(Superseded the same day by the user's decision: a writing presentation is made
   under `always` and offered by name under `onRequest`, below.)*

   **The budget** (64 calls a request; the setting `funcEvalCallBudget` since 2026-11-01, 1 to
   1000, default 64 -- NEXT.md's question 7) now covers a whole listing, where many values can each
   need a call. Past it nothing is truncated silently and nothing shows the wall it stopped
   at: the read runs once more with the table offering what still waits (`ValueTable::
   offer_calls`), so every such row -- a presentation, a property row, an evaluation's result
   -- is a lazy offer naming its call, and its expansion is a request with a budget of its
   own. Measured on `Rendering.Sample.Many`, 70 values whose `ToString` takes a lock: rows 0-63
   made, 64-69 offered, row 69's expansion `{locked 69}`.

   **Conditions and logpoints** make no call and run no rendering code: they render with the
   plain `describe`, outside any rendering scope. *(Since the user's decision of the same day
   they may make calls under `onRequest` and `always`, below; they still run no rendering code.)*

   *Tests.* `cargo test` 297 -> **302**, warning-free: `tests/funceval_rendering.rs` +5 --
   `always` renders each presentation (interpreted and made `ToString`, a display property
   behind a lock, a display method, a proxy made with `Raw View`) and refuses the writing
   `ToString` with the program unchanged; `onRequest` interprets what it can and offers each
   presentation that needs a call, the proxy as `Proxy View`, every expansion making it;
   the budget (64 made, 6 offered, one expanded); `never` word for word (`Display`'s
   `{Sum}`/`{Describe()}` fall back, `Members`' `counted` raw with its count) beside
   `onRequest`/`always` on the same corpora; `exceptionInfo`'s message in each mode on
   `new Exception()`. `corpus/FuncEval` gains `Rendering` and its types, appended.
   vscode-smoke 92 -> **97**.

   *difftest* (difftest/README.md has the classes): seven scenarios moved, recorded class by
   class, each pairing its own; `func_eval_reach.py` adds the always arm to **`display`,
   `members`, `shapes`, `views`** (thirteen scenarios). Rows now agreeing with an oracle that
   did not, by path, against the 01:27Z archive: under `always`, **91**, all with sharpdbg
   (`views` 40, `members` 18, `nc-nojmcexceptionbreakpoint` 16, `nc-exceptionbreakpoint` 13,
   `shapes` 3, `display` 1); under `onRequest`, **6** (`views`' `Count = N` 5, `display`'s
   `{Sum}` 42), with sharpdbg. None newly with netcoredbg, which renders none of these. Whole suite on
   `f37466b` (02:16Z-02:42Z): 41 of 41 green.

   **What step 4 leaves:** a struct's presentation that needs a call (no handle holds a
   struct in place -- `CreateValue`/a box, step 5's machinery); `[DebuggerDisplay]`
   fragments with arguments or operators; a proxy on a struct; the user's answer on writing
   calls, which these rows now show; step 5 (writes).

   **Built 2026-10-20 (linux-x64): step 5 -- writes, and the struct values a made call takes**
   (`session.rs` `set_variable`/`set_expression`/`write`/`call_setter`/`make_string`/`make_box`,
   `eval/getter.rs` `setter_of`, `eval/memory.rs` planning, `funceval.rs` the pools;
   `tests/funceval_writes.rs`).

   *Counted first* (`survey_evaluator_gaps.py --writes`, new; on `captures-linux-x64` as
   re-dumped 02:46Z-03:12Z on the step 4 engine). Default arm: set steps refused because the
   write needs a new string **21** (`basics` 3, `nc-generic` 16, `nc-variables` 2); refused
   because it runs a property's setter **0** -- every property the corpus sets is an
   auto-property, whose backing field hexdbg has always written in place (which is all its
   setter would do); 160 set steps succeed, 298 are refused for reasons of the language (cannot
   convert, out of range, not assignable). Refusals naming an argument no call could be handed:
   a string the interpretation built **21** (`collections`, `linq`, `nc-evalarraysindexers`,
   `views`), a struct held in place **1** (`generics`' `point.ToString()`). Always arm: built
   strings 20, struct copies **6** (`dictmims[myInts[k]]`). Struct presentations step 4 left at
   `{Ns.Type}` (`--rendering`): `Generics.Point` 2, `ValueTuple` 2, `Span`/`ReadOnlySpan` 2,
   `DateTime` 1. **Not step 5's, and not built:** 11 `nc-variables` sets netcoredbg answers
   through a user-defined implicit conversion (`TestImplicitCast1 litClass = 'A'`, an
   `op_Implicit` call) and 6 that need an explicit one.

   *Writes: the rule.* A `setVariable` or `setExpression` is the user's explicit act, asked for
   by name, so what it needs run in the program runs under `onRequest` as well as `always`.
   Under `never` the handlers keep the engine's old path, so every refusal is the old sentence
   word for word (`'X' is a property, and assigning to it runs its setter, which is a
   func-eval`; `assigning a string needs a new string object in the debuggee
   (ICorDebugEval::NewString, a func-eval), which is Phase 3; ...`; both asserted). Otherwise:
   - **A property with a setter** -- a row of an object or of its `Static members`, or a
     `setExpression` naming `obj.P`, `Type.P` (a non-generic type) or a bare `P` of `this` or
     the frame's type -- where no field or local of that name answers first, is assigned by
     running its `set` accessor (`CallParameterizedFunction`). The value is converted as an
     assignment converts it: a literal by the literal rules, written into an argument value of
     the parameter's type the runtime makes (`CreateValue`); an expression evaluated and
     converted implicitly; a value of the parameter's own type passed as it is (an enum by its
     bytes, a struct in place, an object by a handle; an object to an `object` or a base-class
     parameter); a string made in the program. A struct receiver is passed in place, so the
     setter changes the program's struct (`Writes.Sample.Spot.X = 3` reads back 30). A setter
     that throws is the answer: `'X' is not set: its setter 'T.set_P' threw E: message`, and
     what it wrote before throwing stays written, as in the program.
   - **A string the program does not hold** -- a literal, or a string the evaluator computed
     (`"a" + "b"`) -- assigned to a `string` or an `object`, is made
     (`ICorDebugEval2::NewStringWithLength`, so an embedded NUL survives) and stored with
     `ICorDebugReferenceValue::SetValue`; the target is read again after the making, which was
     a `Continue`. A class target other than `object` keeps its old sentence (C# would need a
     conversion this does not look for).
   - **The response is the read-back**, read as a request (a getter that needs a call makes
     it). The harness's own read-back, a separate request after the set, agrees: every set
     step that succeeds reads back the written value (below).
   Not built: a user-defined conversion (`op_Implicit`, above; **built 2026-10-24**, below), a whole struct from a computed
   one, a `decimal` or `Nullable` setter parameter from a literal, an interface parameter, a
   static property of a generic type named with its arguments (`TestGeneric<int,string>.P =
   ...`: a write resolves no written type arguments yet), an indexer's setter.

   *NewString for evaluations: the decision.* A string the interpretation built (`ldstr` or a
   concatenation) that a call to be made takes is made in the program -- **under exactly the
   modes and requests that make the call**: with the call under `always`; under `onRequest`
   only when the call is (the offer names the call, and its expansion makes the string, then
   the call); never under `never`; and never on its own. Why it may be: making a string is an
   *allocation*, not a write to program state. No object the program holds changes and nothing
   it holds refers to the new string, so the program can observe it only through GC timing and
   reference identity -- and identity is the one honest difference, recorded here: a made
   string is not interned, so inside the call it is never the same object as the program's own
   literal of the same text (`object.ReferenceEquals(s, "c")` in the callee). Step 3's escalated
   `newobj` and step 4's proxies already allocate in the program under the same modes. One
   string per text per request (a pool disposed with the request), as `ldstr` interns within a
   module. The string takes a round of its own, like a call: the next round finds it in the
   pool and records the call with it, so ordinals stay true.

   **A frame that needs one is taken only where no frame further out can be made without
   one.** Measured: nearest-first alone made `StringBuilder.Append("   at ")` inside
   `StackTrace.ToString`, and the interpretation then reached `Append(char)`'s store into the
   builder's chunk array -- which is *not* the made object itself (step 3's exemption covers the
   escalated `newobj`'s own object, not what its constructor allocated) -- and refused the next
   frame out as a writing call; `$exception.StackTrace` regressed in
   `tests/funceval_escalation.rs` until this. So a frame that needs a string (or a box, below)
   is deferred; an outer frame taking only program values wins, as before step 5; and at the
   last frame offered, the innermost deferred one is taken (`System.String.
   GetNonRandomizedHashCode` for `dict["c"]`, `CompareInfo.IsPrefix` for
   `StartsWith("B")` inside a lambda).

   *Structs: what this runtime allows (measured on 10.0.13 with a probe, kept in the session's
   scratch, then removed).*
   - `ICorDebugEval::CreateValue(ELEMENT_TYPE_VALUETYPE, class)`: **`E_INVALIDARG`**
     (`0x80070057`), as `CordbEval::CreateValue` reads.
   - `ICorDebugEval2::CreateValueForType` on a struct's `ICorDebugType` (`GetType` says
     `VALUETYPE`): **`S_OK`, and a null *reference*** -- `GetType` `CLASS`, size 8, no
     `ICorDebugGenericValue`. The runtime's `CordbType` keeps a struct as `E_T_CLASS` inside and
     answers `VALUETYPE` only outward, and `CreateValueForType` makes a reference for `CLASS`. So
     no right-side value can hold a struct's bytes, whatever the source's first reading says.
   - **A box**: `ICorDebugEval2::NewParameterizedObjectNoConstructor` on the struct's class makes
     one of its default (`funceval.cpp`'s `AllocateObject` on a value type's method table),
     handed back as a strong handle whose referent is an `ICorDebugBoxValue`; its `GetObject` is
     the struct, an `ICorDebugGenericValue` whose `SetValue` writes the bytes (read back equal),
     and field by field through `GetFieldValue` works the same. Passed as the receiver of the
     struct's `ToString` with `X` changed to 42, it answered `"(42,6)"`: the runtime unboxes it
     (`BoxFuncEvalArguments`; for a value class's method `this` is unboxed). Handed to a
     managed method as a by-value argument it arrives intact too, an `IntPtr` field included
     (a scratch probe, 2026-10-20: one-`IntPtr`, one-`long` and two-`IntPtr` structs read out
     of an array and boxed for a method behind a lock each answered its bytes exactly). **Handed
     to a method with no IL body it does not**: the FCall `RuntimeMethodHandle.GetMethodTable(
     RuntimeMethodHandleInternal)`, made with the copy boxed, answered `MethodTable*`s of 0,
     of `0x0000019200012e` and of the handle plus `0x20` across three runs (below).
   - **A struct in place, passed as the live value**: `CordbEval::GatherArgInfo` sends its home
     (an address, or a register) and `funceval.cpp` passes a value class's `this` *by reference*
     to it ("the 'this' parameter is always passed by reference"), so a mutating method mutates
     the program's struct -- measured by the setter above.
   *What is built.* (1) A struct the program holds in place -- a local, a field, an element, a
   static in its box -- as the receiver or an argument of a made call, an escalated frame, a
   setter's receiver, or a proxy's constructor argument: passed as the live value
   (`CallArg::InPlace`) in the round that recorded it, since the next `Continue` neuters it;
   a replay knows the frame again by the home's address and the struct's bytes (a call that
   changed it is not the call the memo answered). (2) A *copy* of a struct the interpretation
   holds (`Value::Struct`: an `ldelem`, an `ldfld`) is boxed first, in a round of its own, into
   a per-request pool keyed by the copy's identity (its type and every field, objects by
   address); its fields may be numbers, nulls, the program's objects, made strings and nested
   copies of the same kind -- an interpreter-built object or a struct in place among them is
   refused by name. (3) So a struct's `ToString` override (`Generics.Point`, `ValueTuple`,
   `Guid`) and its `[DebuggerTypeProxy]` (`Span<T>`'s `SpanDebugView<T>`, whose `Items` builds an
   array in the program) are made: offered under `onRequest`, made under `always`.
   *Not built:* a struct a made call *returns* is refused -- on both paths since `a2060d4`
   (below): kept through a strong handle, a `RuntimeMethodHandleInternal` the QCall
   `GetStubIfNeededInternal` returned read back a field of native garbage (`0x7f5040000fc0`
   where the handle passed in was `0x7f5cdb528bb8`); boxing a `ref struct` copy (a `Span` in
   place is passed live and needs no box).

   *Found by the whole suite, fixed (`a2060d4`).* The first whole-suite run on `b925546`
   (04:04Z-04:28Z) was 40 of 41 green: `nc-evaluate`'s always arm lost its last two (another
   run, four) stops, the program exiting with code 0 while a delegate's `Method` row was
   expanded ("the program exited while 'System.RuntimeTypeHandle.GetRuntimeType' ran"); in
   the same run a `Method` row read "the getter threw System.NullReferenceException". Traced
   (a temporary argument and answer line in `make_call`): step 5's box let a
   `RuntimeMethodHandleInternal` copy -- read by `IRuntimeMethodInfo.Value` out of the object
   `Delegate.FindMethodHandle` returned -- reach two *leaf* calls step 3 never reached, because
   step 3 could hand a struct copy to nothing: the FCall `GetMethodTable` (garbage, above) and
   the QCall `GetStubIfNeededInternal`, which returns a struct and which the leaf path, unlike
   escalation, did not refuse for it. The next call made with either garbage value
   (`GetRuntimeType(MethodTable*)`, `IsConstructor`) took the program down. Fixed as the class:
   (1) **a box is handed only to a method with an IL body** -- an escalated frame, a
   presentation, a setter; a leaf call (a JIT placeholder, a method with no IL body) whose
   argument is a struct copy is refused ("its argument N is a copy of a struct the evaluation
   holds, and a box of one is handed only to a method with an IL body"), so escalation makes the
   frame that called it instead -- here `RuntimeMethodHandle.GetDeclaringType(IRuntimeMethodInfo)`
   and `RuntimeType.GetMethodBase`, which take the handle *object*; (2) the struct-return
   refusal is one check (`struct_return`) both paths ask. A delegate's `Method` now stops where
   step 3 stopped it, at `GetMethodImpl`'s store into `_methodBase`, refused by name, and all
   14 stops are reached. A struct *in place* handed to a leaf call is not refused: it takes
   another runtime path (`GatherArgInfo` sends its home; no unbox), and nothing measured it
   wrong -- recorded, not assumed safe. Also in `a2060d4`: the interpreter's refusals no longer
   double the article ("comparing a a managed pointer"); seven sites, the precedent at its
   `ldflda`.

   *Also found, not fixed:* with the key boxed, `dictmims[myInts[1]].s` (always) gets past the
   hash and stops at `ceq` between a managed pointer and the interpreter's own box ("comparing a
   managed pointer with an object this evaluation built", `ExecError::Invalid`, which is never
   escalated by design) -- most likely `constrained. callvirt Equals` on a struct that does not
   override it, where ECMA-335 III.2.1 boxes `this` and the interpreter passes the pointer; not
   verified. An interpreter follow-up. **Verified and fixed 2026-10-20** (below, "Built ... the
   bugs the two slices found"): `ObjectEqualityComparer<MyInt>.Equals` ran `Object.Equals` with
   the pointer; the value is boxed now and dispatched to `ValueType.Equals`.

   *Tests.* `cargo test` 302 -> 310 -> **311**, warning-free: `tests/funceval_writes.rs` +8 (`never`
   refuses a setter and a string word for word; a setter and a string set in both `onRequest`
   and `always`, through `setExpression` and a row's `setVariable`, with read-back, a computed
   string, a static setter and a conversion refused; a setter that throws; a struct in place as
   a setter's receiver and a call's, with a string argument; a struct copy boxed for a call; a
   struct's `ToString` by mode; a struct's proxy by mode; and, with `a2060d4`, a delegate's
   `Method` three times under `always` with the program alive after each -- it fails without
   the fix), funceval unit +1 (a wanted string
   takes the round), and `tests/funceval_calls.rs`'s `StartsWith("B")` now answers `true`
   (sharpdbg's answer; step 3 asserted its refusal). `corpus/FuncEval` gains `Writes`,
   `Written`, `Gauge` and `Spot`, appended, reached through a module initializer so every mode
   reads them alike, and `Writes.Doubler` (a delegate), appended with the fix.

   *Counted after* (`--writes` and `--rendering` on the whole-suite dump of `a2060d4`): default
   arm, set steps refused for a new string or a setter **0** (were 21), 181 succeed (were
   160), the 298 refusals of the language unchanged; refusals naming an argument no call could
   be handed **0** in both arms (were 22 and 26). Struct presentations: `Generics.Point` and
   `ValueTuple` offered under `onRequest` (made on expansion and under `always`), `Span` and
   `ReadOnlySpan` keep `{Ns.Type}` as their value (their `[DebuggerDisplay("{ToString(),raw}")]`
   is a display fragment with a call and a format specifier, not built) but list a `Proxy View`;
   `DateTime` 1 (`usings`' `DateTime.MaxValue`) is still `{System.DateTime}` under `always`,
   not looked into (looked into and fixed 2026-10-20: three interpreter walls, below, "Built
   ... the bugs the two slices found"). The harness half, with every class and verdict, is difftest/README.md
   "Func-eval's second slice, step 5".

   **Built 2026-10-20 (linux-x64): the user's two decisions** (`eval/memory.rs` `escalate`,
   `funceval.rs` `writing_name`/`calls_phrase`, `session.rs` `run_gates`/`gates_with_calls`/
   `next_held`; `tests/funceval_conditions.rs`, `corpus/FuncEval`'s `Conditions`).

   *Counted first* (`survey_evaluator_gaps.py --walls` on `captures-linux-x64` as re-dumped on
   the step 5 engine, 41 green): the writing-call refusal ("... is not decided") held **257**
   rows in the always arm (`TargetSite` 138, `Data` 69, `Dictionary.Keys`/`Values` 24, the
   sorted collections' 16, `Delegate.GetMethodImpl` 10) and **54** in the default arm (an
   offer's expansion reaching it: `Keys`/`Values` 32, the sorted collections' 16, `TargetSite`
   4, `Data` 2). After: **0** in both; the default arm's 48 `Keys`/`Values` rows are offers
   naming the call and the store.

   *Writing calls, as built.* Escalation takes a frame that reached a store into the program
   like any other frame (the `wrote` it is handed only names the store): **`always`** makes it,
   implicit reads included, so a listing of an exception shows `Data` (`Count = 0`, a
   `ListDictionaryInternal`), `Source` (`"Graphs"`), `TargetSite` (`{Void Boom(Int32)}`), and a
   delegate's `Method` a `RuntimeMethodInfo`; **`onRequest`** offers it by name and says it
   writes -- `<not evaluated: this needs a call to 'FuncEval.Escalation.Bump' (which writes to
   the program: a store to 'FuncEval.Holder.Field') run in the program; expand to run it>` --
   and the expansion or a `repl` evaluate makes it; **`never`** opens no replay, so the
   interpreter's own store refusal stands word for word as before step 3 (`'X' is not
   evaluated: an evaluation does not write to the debuggee; the interpreter reached a field
   store`, asserted). Rendering follows the rule (a writing `ToString` made, or offered by
   name), and the special cases that kept the refusal visible in a value or a display fragment
   are gone, with `WRITES_UNDECIDED`: no message claims an open question. **The state the
   program is left in is the oracles'**: after `error.Data`, `_data` holds a
   `ListDictionaryInternal`; after `Source`/`TargetSite`, `_source` and `_exceptionMethod` are
   filled; after `Method`, `_methodBase` (all asserted, and diffed against netcoredbg below).
   **The program stays alive after every made writing call** (each test reads the program
   after); step 5's regression -- `Delegate.Method` reaching runtime-internal leaf calls that
   killed the debuggee -- still passes, now three fresh programs each making `GetMethodImpl`
   whole (the first read is the one that takes the leaf path; it caches `_methodBase`).
   *A listing is a snapshot after its calls*: it is one request run again after each call, so
   a backing field listed before the property whose getter writes it reads the written value
   (`_data`, `_source`, `_methodBase`, `m_toString`); netcoredbg reads the field first and
   writes it after. Same final state; recorded `expected`.

   *Breakpoint conditions and logpoints, as built.* `bookkeeping` (on the controller thread,
   after the callback has returned -- verified: `continue_on`'s callback guard passes, and the
   `Continue` a func-eval is goes through it) no longer reads a hit's gates itself when any of
   them has a condition or a log message and the mode is not `never`: it leaves the hit
   (`Process::gate_work`) and `handle_event` runs the gates with the process in hand
   (`gates_with_calls`: a temporary stop on the hitting thread, taken apart afterwards; its
   controller is the last callback's, since a func-eval ends on its own `EvalComplete`, and that
   is the one continued or stopped on). Each condition is evaluated as a `repl` evaluate is --
   the replay, escalation, type initializers, the cross-thread wall, the timeout and the abort
   -- then the hit count, then a logpoint's holes, each its own request. The order and the hit
   counting are `run_gates`, shared with the `never` path, so hit counts are unchanged (a hit
   the condition refuses is not counted). A condition that fails or is refused stops with its
   message on the breakpoint, as before. Under `never` the gates are read in `bookkeeping` with
   no call, the code path before the decision.
   - **Another thread's hit during a func-eval** (a condition's call, or a user's evaluation):
     its callback arrives in `during_eval`, where no call can be made inside a call, so its
     gates are deferred (`Process::deferred_gates`; `Controller::evaluating` says a func-eval
     is pumping) and run afterwards, before anything resumes the process -- after the hit's
     own gates in `handle_event`, or at the next `continue` (`next_held`, after the held
     stops). The thread is still where it hit (the freeze kept it there). A step drops them, as
     it drops held stops. Measured with two threads released together onto one conditioned
     line, six hits each: every run deferred some hits (8 deferrals in two runs), and each
     thread stopped exactly at its own `k` = 0, 2, 4, six stops, stable over five repeats, in
     both modes; a condition hit on a thread other than the one last stopped likewise.
   - **A step over a call with a conditioned breakpoint inside it** (the condition's call made
     on the stepping thread): where the condition does not hold, the step completes on the
     next line -- the runtime keeps the stepper out of the evaluation -- and where it holds, the
     breakpoint stops the step (a test).
   - **Requests during a condition's func-eval** are postponed and are now answered after the
     event that ran it, not only after a request (a client asking while the program runs would
     otherwise have waited for its next request).
   - **Per-hit cost** (`the_per_hit_cost_of_a_condition_that_makes_a_call`, 25 hits between two
     stops of a 100-iteration loop, this box): `i % 25 == 0` under `never` 1.6 ms a hit, the same
     under `always` 1.6 ms (the new path costs nothing where no call is made), and
     `FuncEval.Conditions.Every(i, 25)` -- a lock, so `Every` is made in the program at every
     hit -- **6.2-6.8 ms a hit**, about 5 ms a func-eval.
   - **The timeout**: a condition whose call waits in 10 ms sleeps for 30 s, with
     `funcEvalTimeoutMs` 500, stops after **1.03 s** with "... did not finish within 500 ms
     (funcEvalTimeoutMs) and was aborted ..." on the breakpoint; the thread is where it hit and
     the program runs on to its end. **One long uninterruptible wait is not bounded by the
     timeout alone**: `Thread.Sleep(30000)` in the call outlived both the gentle and the rude
     abort, and the evaluation was declared lost after 6.5 s (timeout + 2 s + 3 s, the
     primitive's bound since the first slice); the breakpoint still stops, saying so.
   - **Logpoints**: a hole that needs a call makes it (`every={FuncEval.Conditions.Every(Passes,
     2)} guarded={FuncEval.Conditions.Cached.Guarded}` writes `every=false guarded=7`); under
     `never` the hole is the refusal in braces, as before. Holes still render with the plain
     `describe` (no `ToString`), as before.
   - A condition whose call writes (`FuncEval.Conditions.Cached.Text == "7"`) is made under
     `onRequest` and `always` -- the user's request -- and leaves `_text` = `"7"`; under `never`
     it stops with the store refusal and the program is unchanged.

   *Tests.* `cargo test` 311 -> **317**, warning-free: `tests/funceval_conditions.rs` +6 (a
   condition that makes a call in each mode; the per-hit cost; a writing condition and a
   logpoint whose holes make calls, by mode, with the program state after; the timeout; two
   threads; a step over a conditioned breakpoint); `funceval_escalation.rs`'s writing test now
   asserts each mode (made, offered then expanded, `repl`, `never` word for word, the program
   alive and its state after), its exception getters made with `_data`/`_exceptionMethod`
   filled; `funceval_rendering.rs`'s writing `ToString` made (`{cached}`) and offered;
   `funceval_writes.rs`'s `Delegate.Method` regression made in three fresh programs;
   `funceval_calls.rs`'s condition test by mode. `corpus/FuncEval` gains `Conditions`, appended,
   run on a thread of its own from a module initializer only when the launch sets
   `FUNCEVAL_CONDITIONS=1` (run inside the module initializer itself, its two threads
   deadlocked: no other thread runs a module's code until its initializer returns).

   *Found, not fixed* (the harness half has the rows): with `TargetSite` now read, a
   `RuntimeMethodInfo`'s listing shows hexdbg **answering `IsCollectible` true where it is
   false** (a wrong answer, both arms; `GetIsCollectible` is a QCall returning `Interop.BOOL`,
   the read-back of its answer the likeliest cause, not verified), "execution ran past the end
   of the method body" (`Attributes`, `ReturnTypeCustomAttributes`), a refusal sentence that
   lost its start ("or on an object reference and a 32-bit integer"), and a shadowed base
   getter interpreted non-virtually that throws `NotImplementedException`. Interpreter
   follow-ups. **All four fixed the same day** (below, "Built ... the bugs the two slices
   found"): the wrong answer was not the QCall's read-back -- no call was made at all; the
   override walk read `mdFinal` as `mdNewSlot`.

   *difftest* (difftest/README.md, "The user's two decisions"): `gates` gains two conditions
   that make a call and a logpoint hole that does -- all three oracles agree with hexdbg where
   it stops; five scenarios moved, recorded class by class; the always arm added to `basics`
   (seventeen scenarios); `graphs`' unscoped reflection-internals rules scoped to the oracle
   pairings after they had come to bless 373 hexdbg rows. Under `always`, 763 rows newly agree
   with netcoredbg and 415 with sharpdbg. Whole suite on the triaged tree: green (one per-run
   row re-opened in `graphs` and was given a narrow rule; re-run live green). vscode-smoke
   104/104. Commits `fd75ab8` (engine), `672a255` (difftest, smoke).

   **Built 2026-10-20 (linux-x64): the bugs the two slices found** (`eval/memory.rs`
   `override_on_type`/`constrained_target`/`parameterized_type`/`same_type`, `eval/getter.rs`
   `interpret`, `cil` `interp.rs` `run`/`invoke_with`/`load_through`/`cast`/the comparisons,
   `funceval.rs` `spend_inits`; `tests/funceval_dispatch.rs`, `corpus/FuncEval`'s `Dispatch`).
   Each root-caused from evidence (a probe at the stop with `HEXDBG_TRACE` and
   `HEXDBG_EVAL_TRACE`, then the runtime source), fixed as its class.

   *1. The wrong answer, `IsCollectible` true.* **Not the QCall's read-back.** The trace showed
   no call made at all: `RuntimeMethodInfo.get_IsCollectible` reached `callvirt
   MemberInfo::get_IsCollectible` on its reflected `RuntimeType`, and the override walk ran
   `MemberInfo`'s body, `=> true`. The walk read `mdNewSlot` as **0x0020, which is `mdFinal`**
   (corhdr.h: `mdNewSlot` is 0x0100), so `RuntimeType`'s `sealed override IsCollectible`
   (attributes 0x8e6) was skipped as if it hid the slot. The class, all fixed: (a) every
   `sealed override` was skipped and the next override up -- or the base body -- ran: a silent
   wrong answer wherever a `sealed override` answers (CoreLib has them in 30 files:
   `RuntimeType`, the encodings, ...; the corpus's own code has none); (b) a `new virtual`
   (newslot) of the same name was taken as an override, so a call through the base reached the
   hiding method; (c) and below it, an override of the hiding slot; (d) a C# 9 covariant
   override (`newslot` + `.override`, a signature of its own) was never found; (e) a boxed
   value never reached `System.ValueType`'s or `System.Enum`'s overrides
   (`ValueType.Equals`/`GetHashCode`, `Enum.ToString`), because `values::hierarchy` stops short
   of them, so `Object`'s body ran (`GetHashCode` hashed the box's identity). The walk now
   follows the slot from the declaration down: an override (`virtual`, not `newslot`, same name
   and signature, or a `MethodImpl` naming the slot's holder) takes it, a `virtual newslot` of
   the same name and signature ends it, and `ValueType`/`Enum` are walked for a receiver.
   *Did a recorded row carry a wrong answer for this reason?* Searched: every hexdbg value the
   fix changed from one answer to another, scenario by scenario, between `captures-linux-x64`
   (re-dumped on `f075b7f` this morning) and the fixed engine's whole-suite dump (below), and
   every listing's `P (Base)` row beside its `P` row in the archive: **only the five
   `IsCollectible` rows** (`graphs`, both arms; recorded `gap` as a wrong answer). The
   return-width hypothesis was checked anyway: a made call's enum return comes back boxed
   (`funceval.cpp`: a `VALUETYPE` return whose normalized type differs is `RetValueType`, a
   box), is held as an object and unboxed at its underlying type; a `bool` one is read at its
   own size. Nothing on that path was wrong.

   *2. The three interpreter refusals.* (a) **A shadowed base getter run without dispatch**:
   a listing's `ReturnType (System.Reflection.MethodInfo)` row ran `MethodInfo.get_ReturnType`
   itself -- `throw NotImplemented.ByDesign` -- because `getter::interpret` entered with `run`,
   which is a `call`. A property read through a value is a `callvirt`, and both oracles'
   func-evals dispatch it (`funceval.cpp` `GetCallTarget(&objRef, ...)`), so the base row shows
   the override's answer: `interpret` now enters with `invoke` and dispatches on the receiver.
   (b) **"Execution ran past the end of the method body"** was the same rows reaching an
   `abstract` getter (`MethodBase.Attributes`, `MethodInfo.ReturnTypeCustomAttributes`) whose
   body is empty; `Interpreter::run` entered an empty body where a nested call hands it to
   `call_out`. `run` is now `invoke_with` without dispatch: the intrinsic, the placeholder and
   `call_out` as for any call. (c) **"or on an object reference and a 32-bit integer"** is the
   opcode `or` (the sentence had not lost its start; it read as if), reached because **every
   value type named by a `TypeDef` or `TypeRef` resolved as a class**: `parameterized_type` tried
   `GetParameterizedType(ELEMENT_TYPE_CLASS)` first and the runtime does not check what it is
   told (measured: `MethodBase.InvokerArgFlags`, an enum, and `RuntimeFieldHandleInternal`, a
   struct, came back `ELEMENT_TYPE_CLASS`). So `new InvokerArgFlags[n]` held null references
   and `flags[i] |= ...` refused; the same resolution fed `box`, `initobj`, `constrained.`'s
   value-type test and a field's owner type. It now decides by what the type extends, as
   `instantiate` does. Refusals at an arithmetic or bitwise instruction quote it (`'or' on
   ...`).

   *3. `ceq` between a managed pointer and the interpreter's box* (`dictmims[myInts[k]]`):
   verified -- `ObjectEqualityComparer<MyInt>.Equals` reaches `constrained. !T callvirt
   Object::Equals(object)` with `MyInt`, which does not override `Equals`; the interpreter
   passed the pointer, and `Object.Equals` compared it with the argument's box. III.2.1 is now
   followed: where `T` does not provide the virtual method itself (`Memory::constrained_target`),
   the value is boxed and the call dispatched on the box (`ValueType.Equals`). A `callvirt`
   whose receiver is a struct value -- a box the program holds, read unboxed -- is boxed and
   dispatched too. `dictmims[myInts[1]].s` answers `"one"`, as both oracles (always).

   *4. `DateTime.MaxValue` `{System.DateTime}` under `always`: three walls, each a bug, no
   limit.* (a) `DateTime.ToString` is `ldarg.0; ldobj DateTime; ...`, and the receiver of an
   entry is the program's value itself (no pointer of the interpreter's exists for it), so
   `ldobj` refused "through an object reference" (`Invalid`, never escalated); `ldobj` through a
   reference to a value now copies it. (b) `CultureInfo.CurrentCulture` reads the
   `[ThreadStatic]` `s_currentThreadCulture`, which answers `CORDBG_E_STATIC_VAR_NOT_AVAILABLE`
   on a thread that never set it, before and after `CultureInfo`'s initializer: the read noted a
   missing initializer every round, a noted one closes escalation, so the request ended on the
   read's refusal. Once the session has run every initializer a request waits on and a read
   still fails, the round runs again with that read open to escalation
   (`funceval::spend_inits`, once a request); `CurrentCulture` is then made. (c)
   `CultureInfo.GetFormat` compares `typeof(...)`s with `Type.op_Equality`: two type handles,
   compared now by the type they name (`Memory::same_type`; a handle is never null), and `left
   is RuntimeType` on a handle answered (`Memory::runtime_type`). `touched` and
   `DateTime.MaxValue` render `{12/31/9999 23:59:59}` (this box's culture), sharpdbg's text;
   under `never` nothing runs and they stay `{System.DateTime}`.

   *Also reached by the same fixes:* `Span<T>`/`ReadOnlySpan<T>`'s `[DebuggerDisplay
   ("{ToString(),raw}")]` (wall (a): a struct receiver) is offered under `onRequest` and made
   under `always` -- `"System.Span<Int32>[4]"`, `"hello"`, quoted as a display fragment is
   (sharpdbg never quotes).
   *Found, not fixed:* `myInts[1].GetHashCode()` (`always`) answers "the call threw
   NullReferenceException": the binder takes `ValueType.GetHashCode` with the struct in place as
   `this`, and its `RuntimeHelpers.GetMethodTable(this)` placeholder is made with the in-place
   struct for an `object` parameter -- the case step 5 recorded as "not refused, not measured
   wrong", now measured wrong. Not in any scenario.

   *Tests.* `cargo test` 317 -> **328**, warning-free: `cil` +3 (an entry with no IL is a
   `call_out`; a refused instruction quoted; two type handles compare by type, a handle is
   never null), `tests/funceval_dispatch.rs` +8 (the `IsCollectible` row; the slot walk --
   sealed, hidden, covariant -- under `never`; a listing's base rows, in the corpus and under
   `TargetSite`; an enum array named by a `TypeDef`; `dictmims` and a struct key compared
   boxed, a boxed struct's hash the program's; a boxed struct's dispatch under `never`;
   `DateTime` by mode). Every one fails on the engine before the fix (run with the source
   reverted).

   *difftest* (the pass was stopped mid-run on 2026-10-20 and its triage applied and verified
   2026-10-24): 196 entries in seven scenarios, recorded class by class -- `graphs` 30 (rows
   under `TargetSite`/`_exceptionMethod` that the dispatch fix moved: 14 `expected`, 16 `gap`),
   `nc-exceptionbreakpoint` 77 and `nc-nojmcexceptionbreakpoint` 59 (the always arm's
   `TargetSite` listing, `gap`; one `SerializationStackTraceString` offered past the budget),
   `nc-evaluate` 18 (a delegate's `Method`/`_methodBase` listing, `gap`), `collections` 6
   (`Span`/`ReadOnlySpan`'s display now offered or made), `usings` 3 and `nc-variables` 3 plus
   one rule (`DateTime` and `DateTime?` rendered by `ToString`). Whole suite 2026-10-24 on the
   applied tree: **40 of 41 green**; the 41st, `nc-nojmcasyncstepping`, was sharpdbg failing to
   stop within 30 s while this box was compiling (did not reproduce quietly, not recorded), and
   its quiet re-run opened sharpdbg's decompiled line `470` for two runtime frames that already
   carried 473, 485 and 773 under the same `gap` note (recorded there). `cargo test` 328,
   vscode-smoke 104/104. The `IsCollectible` `gap` entries no longer match anything and are
   left for the prune.

   **Built 2026-10-24 (linux-x64): four follow-ups** (`eval/conversion.rs`, new;
   `session.rs` `write`/`convert_through`/`new_decimal`/`Stopped::user_conversion`/
   `log_point_with_calls`; `eval/memory.rs` `plan_call`/`same_call`/`type_object`; `cil`
   `settle_type_handles` and `Memory::type_object`).

   *1. A user-defined implicit conversion in a set* (11 `nc-variables` sets the record named,
   13 more C# makes). A `setVariable`/`setExpression` whose value's type or target's type is
   one of the program's own classes or structs, with no standard conversion between them,
   runs C# 10.5.4: `D` is the source type and its bases and the target type; `U` the
   `op_Implicit`s they declare from a type encompassing the source to one encompassed by the
   target; the most specific source and target types; exactly one operator or CS0457. The
   operator is made in the program with its argument converted as a setter's is (a literal
   by the literal rules, a value of the parameter's type as it is, a string made first), and a
   `decimal` the program does not hold is made as a box (`NewParameterizedObjectNoConstructor`
   on `System.Decimal`, its fields written as a literal is; the runtime unboxes it for the
   parameter) -- which also lets a `decimal` property setter take a literal, listed above as
   not built. What it returns is stored in the target, read again first (the call was a
   `Continue`), and converted on by a standard conversion (`float f = testClass` runs
   `op_Implicit(TestImplicitCast1) : int`, then widens). Under `onRequest` and `always` (a
   set is the user's own act); `never` keeps the old sentence. **Checked against the
   compiler**: every assignment the scenario makes was compiled on a copy of its three types
   with the .NET 10 SDK -- C# accepts the 24 hexdbg performs (23 compiled; `varClass.
   GetDecimal()` is a `decimal` as `testDecimal` is) and stores the values hexdbg stores, and
   rejects exactly the 8 it refuses (`float`, `double`, `bool`, `string`: CS0266, CS0029).
   netcoredbg performs 11 of the 24 and refuses the 13 that need a standard conversion first
   (`310u`, `testByte`, ..., `varLong = testClass`): gap on netcoredbg.
   Interfaces and nullable lifting are not considered; generic types' operators are not
   looked at.

   **Extended 2026-12-11 (linux-x64): a nullable target.** sharpdbg's re-pin performed
   `varNullableDouble = testClass` (a `double?` from a `TestImplicitCast1`), which the 24
   above did not include and hexdbg refused ("cannot convert ... to 'double'"). C#'s
   standard conversions include the implicit nullable ones (10.2.6: for each identity or
   implicit numeric conversion from `S` to `T`, also `S` to `T?` and `S?` to `T?`), so
   `op_Implicit(TestImplicitCast1) : int` is in `U` for a `double?` target and the `int` it
   returns is widened and wrapped -- 12 (compiled and run with the .NET 10 SDK on 2026-12-11: `double?`
   12, and `int?`, `long?`, `decimal?` targets accepted too). `conversion::standard` now knows them; the store of
   the result already lifted (`values::assign_from`, a `Nullable<T>` target). The binder's
   other uses of `standard` (better conversion target, an operand's operator) ask the same
   question and now answer it as C# does for `T?`. `cargo test --release` 649 passed (the new
   `a_set_converts_out_of_a_class_into_a_nullable` and a unit test with it); `nc-variables`
   re-opened exactly the set's five rows under each hexdbg arm, judged `gap` on netcoredbg
   (it refuses with `''`). Still not considered: a nullable *source*
   of the program's own struct type (`S0`, lifted operators) and interfaces.

   *2. A struct in place passed where an object is taken* (the "found, not fixed" of the
   pass above). `myInts[1].GetHashCode()` (`always`) threw `NullReferenceException`: the
   binder takes `ValueType.GetHashCode` with the struct in place as `this`, and its
   `RuntimeHelpers.GetMethodTable(this)` placeholder was made with the live struct for an
   `object` parameter, whose bytes the runtime read as a reference. `plan_call` now boxes a
   copy (step 5's box) where the callee takes an object -- an `object`, class or interface
   parameter, a generic parameter instantiated as a reference type, or `this` of a method a
   reference type declares (`System.Enum` included, though it extends `ValueType`) -- as C#'s
   `constrained.` does (III.2.1); the placeholder is then refused as a box to a method with
   no IL body (the recorded FCall measurement) and the enclosing `ValueType.GetHashCode` is
   made with the box. `Keys[0].GetHashCode()` equals the program's own `BoxedHash`.

   *3. Logpoint holes rendered as an evaluate renders* (the decisions' "not done"). Under
   `onRequest` and `always` a hole's value is the step-4 presentation -- a `ToString`
   override or a `[DebuggerDisplay]` with a body, its calls made in the hole's own replay:
   `spot={(5,6)} locked={locked 3}`; under `never` nothing runs, `{FuncEval.Spot}` as before.
   No difftest row moved (`gates`' holes are all primitives).

   *4. A program `Type` compared with a type handle* (the 9 `linq` rows, "Type identity").
   LINQ's `TryGetSpan` asks `source.GetType() == typeof(TSource[])`; under `always`
   `GetType()` is made in the program and comes back a `RuntimeType`, while `typeof` is the
   interpreter's handle, and `ceq` (in `ReferenceEquals`, not `Type.op_Equality` as the record
   had it) refused. One `RuntimeType` per type handle, so the object is the handle's object
   exactly when it names the handle's type: `Memory::type_object` reads its `m_handle` and maps
   it back with `ICorDebugProcess5::GetTypeForTypeID` (a value type comes back boxed, which
   `type_identity` treats as the type); refused for a non-`RuntimeType`, a null handle and
   CoreCLR's type-descriptor tag (bit 1). `nums.Sum()`/`Max()`/`Min()` answer 25/9/1 under
   `always`, sharpdbg's values. A side effect, measured: the `graphs` `TargetSite` listing
   spends past one request's 64 calls on both engines (74), and with the comparison answered
   a different row lands past the budget (the base `ReturnType` row, offered by name; its
   expansion answers `{System.Void}`).

   *Tests.* `cargo test` 328 -> **340**, warning-free: `eval::conversion` +4 (C#'s pick for
   each of the scenario's assignments, a base class's operator, ambiguity, built-in types),
   `tests/funceval_conversions.rs` +4 (into a class, a struct and another class; out of a class
   and on; what C# refuses; `never`), `funceval_dispatch.rs` +2 (the struct in place boxed;
   `Sum`/`Max`/`Min`), `funceval_conditions.rs` +1 (the logpoint), `cil` +1 (a program `Type`
   against a handle, both orders, `ceq`/`cgt.un`/`bne.un`, unmapped refused). Each fails with
   its change switched off. `a_runtime_method_infos_base_rows_are_its_own` now expands an
   offered row (the budget above).

   **Built 2026-10-24 (linux-x64): a struct copy the evaluation holds, shown read-only --
   decided by the user the same day** (`values::StructCopy`, carried as `Error::Copy` beside
   `Error::Synthetic`; `eval/memory.rs` `struct_copy`; `binder.rs` `Carried::Copy`;
   `session.rs` `refuse_copy_write`/`copy_receiver`/`copy_parent`). The question: an answer
   that is a *copy* of a struct the interpreter read out of the program (`views`'
   `byName["unit"]`, a `Point` the interpreted indexer `ldobj`'d from an entry; `dictmsmi[k]`'s
   `MyInt`) has no live value -- nothing in the program holds that copy -- and was refused
   "it returns a 'Views.Point', which is not rendered yet". Two ways were put to the user:
   (a) show the copy read-only with its fields, nothing made in the program; (b) box it in the
   program and show the box as a live value. **Visual Studio's behaviour decided it** (asked
   the same day; from its documented C# semantics, not measured -- vsdbg is not an oracle
   here): it func-evals the indexer, shows the struct result with its presentation and its
   fields, and refuses an edit of a field with C#'s **CS1612** ("Cannot modify the return
   value of ... because it is not a variable"), since the copy is not a variable. (b) would
   have let a `setVariable` write a box nobody reads -- a silent no-op where Visual Studio
   says CS1612. **(a), built:** the copy is shown by its `[DebuggerDisplay]` where every
   fragment names one of its fields (`Point`'s `({X}, {Y})` -> `(1, 1)`, sharpdbg's text),
   else `{Ns.Type}`; typed; expandable to its fields (an auto-property's backing field under
   the property's name, a number at the field's declared type, an enum by name, an object as
   the live value, a decimal/nullable as its value, a struct field as a copy of its own); a
   field of it reads through it (`byName["unit"].X`); a write into it -- a row of its
   expansion or a `setExpression` naming a field -- is refused with CS1612's words (naming the
   expression, where Roslyn names the member), in every mode, the receiver read as the
   request reads it (`byName["unit"]` hashes its key with a call under `always`). A node of a
   copy re-reads its path, as every node does. Nothing else is done with a copy yet: not an
   argument, a receiver, or an operand (refused by name); its *properties* are not listed
   (their getters would run against the copy) and no `ToString` is run on it
   (`KeyValuePair`'s `[one, 1]`). **Also built: an enum a getter or a call returns is shown by
   name** (`BindingFlags`, `MemberType`, `InvocationFlags` -> `Initialized`, both oracles'
   value), where it was "not rendered yet" too.

   *Measured.* `views`: `byName["unit"]` `(1, 1)` under `always` (sharpdbg's text; netcoredbg
   ignores the attribute), `sorted._set.Min`/`Max`/... `KeyValuePair` copies with two fields
   (netcoredbg lists four, its func-eval adding the properties; and spells the type
   `<System.__Canon, int>`); `graphs`: the `RuntimeMethodHandle(Internal)` rows expand to their
   field; `nc-evalarraysindexers`: the five `dictmsmi[...].i` always-arm rows now answer 1 and 4,
   **both oracles' values** -- their recorded `gap` entries no longer match. *Tests:* `cargo
   test` 340 -> **343**, warning-free: `tests/funceval_copies.rs` +3 (a copy shown with its
   display and its fields, read through; both writes CS1612 and the value unchanged; an enum
   a getter returns, by name), each failing with the change off;
   `a_value_type_named_by_a_typedef_is_a_value_type` now asserts `InvocationFlags` reads
   `Initialized`.

   **Built 2026-10-24 (linux-x64): display fragments with arguments or operators**
   (`display.rs` `expression_value`/`is_member_path`/`programs_answer`; `frames.rs`
   `TypeScope`, `FrameInfo::type_scope`/`declaring_class`; `eval/mod.rs` `implicit_this`;
   the scope's branches in `frames::locals`, `instantiate::frame_type_parameters`,
   `binder::enclosing_types` and its chain root, `type_prefix`, `static_imports`;
   `getter::has_instance_property`). NEXT.md's item 4, the fragment step 4 left abandoned.

   *What.* A fragment that is not a member path -- an index (`{Items[0]}`, `{Names[1]}`), an
   operator (`{Count + 1}`, `{A == B}`), a conditional, a call with arguments (`{Pick(1)}`) --
   is evaluated by the evaluator as a C# expression with the value as `this`, in the scope
   Visual Studio gives one: an instance method of the value's type (the most derived, where
   the member path's walk starts too). `this` is the only local -- the stopped method's
   locals are **not** in scope (`{Value + local}` is refused, though `Main` has a `local`);
   a simple name is a field of `this` (a static through it), else an instance property of it,
   read as `this.Name` and walked exactly as that spelling is, else a static of the type; a
   bare call binds on the type, its bases and the types enclosing it, `this` the implicit
   receiver; a type name resolves in the type's namespace, then by full name, with no
   `using` (a type has none; a method's file does). The scope is a `FrameInfo` carrying the
   value (`FrameInfo::type_scope`) on the stopped frame, so every read and call is the one an
   evaluation in that frame makes; no second evaluator, and no frame has a scope.

   *The rules are step 4's, by reuse.* Under `never`, `funceval::rendering` is false and the
   fragment answers the old sentence, so the display falls back byte for byte. Otherwise the
   evaluation runs inside `funceval::rendering_code`, as `display_member` does: interpreted
   first, and a call it cannot make recorded on the listing's replay by the existing
   escalation -- made there under `always`, the row offered by name under `onRequest`
   (`values::variable`, unchanged), a call proved to write offered saying so and made under
   `always` (the user's decision of 2026-10-20). What the evaluation answers is the
   fragment: a live value rendered as any is (its own display composing), a computed one by
   its text (a string unquoted under `,nq`). A throw or a null on the way is the program's
   answer and takes the fragment's place as `<error: ...>` -- the member path's rule, by the
   same test; **anything else the evaluator refuses abandons the display**, a name it cannot
   find included: its property lookup stops at a generic base (`find_on_class`), so its "does
   not exist" is not proof -- the trap `values::has_accessor_named` records.

   *Counted first: no recorded row moves.* The corpus's 20 `[DebuggerDisplay]`s (before this) are all
   member paths; CoreLib's source (`refs/`, 10.0.13) has none with arguments or operators
   (`{ToString(),raw}` and the like, parameterless), nor do the 10.0.13 shared framework's
   assemblies (their strings scanned: only parameterless `Name()` fragments). So the corpus
   case is new: `corpus/FuncEval`'s `Fragments`, appended, touched by a module initializer so
   every mode lists the same values. Measured there: **`never`** every row `{FuncEval.X}`,
   nothing run. **`onRequest`**, with no call: `first 4, last 6, b` (array, an index by an
   expression, `List<string>`), `7 false less` (`Count` a property with a body), `picked
   second`, `7` (a struct in place, `{X + Y}`), `ok <error: 'Divide(0)' is not evaluated: the
   call threw System.DivideByZeroException> 5`; `{FuncEval.Scoped}`; offered: `Add(3)` behind a
   lock (`<not evaluated: this needs a call to 'FuncEval.LockedArgument.Add' ...>`, expanded
   `sum 10`) and `Bump(2)`, which writes (`... (which writes to the program: a store to
   'FuncEval.Bumping.Count') ...`; `Count` 0 until the expansion, `bumped 2`, then 2).
   **`always`**: the same, `sum 10` and `bumped 2` made in the listing's replay.

   *Not done.* A member path that runs through a computed value (`{Full.Length}`) still
   abandons (the path walk is unchanged; it is not an expression by shape). A property a
   generic base declares is not read by a simple name, as `this.Count` is not (**both read
   since 2026-11-01**, the entry below). A specifier
   after a space (`{GetDisplayType(), nq}`, a string the framework scan met) is not split
   off, so the fragment is not a path and does not parse: abandoned, as before.

   *Found, not fixed (the evaluator's, not this item's; it predates it).* A Phase 1 chain
   that reaches a property whose getter *computes* its value drops every member after it:
   `FuncEval.Dispatch.Polygonal.Kind.Length` answers `"polygon"` (string), and
   `FuncEval.Fragments.Sample.Operators.Count.Length` answers `6` (int), measured under
   `always` -- **wrong answers**, not refusals. `walk_steps` returns the getter's
   `Error::Synthetic` with `?` as the whole result (`read?`; read from the code, and a root
   static property read through `resolve_bare_identifier` looks likely to do the same --
   unmeasured); the binder's walk (`continue_chain`) refuses a member of a computed
   primitive ("read from a computed value") but, read from the code, returns a computed
   string's `Synthetic` the same way. In a display it reaches a fragment only through an
   operand of a primitive-returning property (`{Count.X + 1}`), but a watch reaches it as
   written. No difftest row was looked at for it. **Fixed the same day** (`eval/mod.rs`
   `after_computed`; the binder's walk reads a computed string back with `string_literal`):
   `walk_steps` carries on from a computed result -- a string's `Length`, a struct copy's
   field read through it, anything else refused, never dropped -- and the binder's walk
   answers a computed string's `Length` and refuses a computed value it cannot carry when
   links follow. `Polygonal.Kind.Length` and `KindOf(Polygonal).Length` answer 7
   (`funceval_dispatch.rs` `a_member_after_a_computed_property_is_read_not_dropped`, failing
   before); `Operators.Count.Length` is refused (an `int` has no `Length`). **The root static
   property route the record suspected: measured, the same wrong answer, fixed** --
   `FuncEval.StaticChains.Computed.Length` (a static property computing `"abcde"`, appended to
   the corpus) answered `"abcde"` under `always`: `type_static`'s `?` returned the getter's
   computed result as the whole chain, and a bare identifier naming a computed static of the
   frame's class went down the not-found path carrying it. Both now hand the rest of the chain
   to `after_computed` (`StaticRead::Computed`); `Computed.Length` answers 5
   (`a_member_after_a_computed_static_property_is_read_not_dropped`, failing before).

   *Tests.* `cargo test` 340 -> **344**, warning-free: `display` +2 (the path/expression
   split, which refusals are the program's answer), `tests/funceval_fragments.rs` +2
   (`always` evaluates each fragment, making `Add` and the writing `Bump`; `never` falls back
   word for word and `onRequest` interprets what it can and offers the two that need a call,
   each expansion making it). Both integration tests fail with `expression_value` switched
   off (the fragment refused as before): `{FuncEval.Indexed}` where `first 4, last 6, b`.

   **Built 2026-11-01 (osx-arm64), found on Jellyfin: a property inherited from a base in
   another assembly, and a bare property name in any frame** (`getter.rs` `find_on_type`;
   `eval/mod.rs` `implicit_this`, `resolve_bare_identifier`; `binder.rs` the name root).
   The first real-application run (`difftest/tools/bench_project.py`) stopped in an ASP.NET
   controller and every `ControllerBase` property -- `Request`, `HttpContext`, `ModelState`,
   `User` -- was refused in every mode, where both oracles answer: bare, "The name 'Request'
   does not exist in the current context"; through `this` or a local, "does not contain a
   field named 'Request' (properties and methods are not evaluated in Phase 1)". *Two causes.*
   (1) `find_on_class` walked the metadata's `extends` only while it named a TypeDef of the same
   module; a base in another assembly is a TypeRef and a generic base a TypeSpec, and the walk
   stopped at either (the field walk, `values::hierarchy`, follows `ICorDebugType::GetBase` and
   never had the problem; `read_row` already fell back to it, which is why expanding the row
   worked). Every lookup with the receiver's type now walks `find_on_type` -- `GetBase`, each
   level's own arguments; a string or a primitive is its class's, as before (a first version
   missed `String.Length` on a getter's string). (2) In a frame, a simple name was looked up
   as a local, a field of `this`, a static -- **never as an instance property of `this`**, not
   even one the class declares itself ("'Code' is not evaluated: it is a property or method,
   and those are Phase 3"); only a display's scope had `implicit_this`. Now any frame with a
   `this` has it, after C#'s first step (a local -- pattern variables and the debugger's
   pseudo-locals included -- wins): the name is walked as `this.Name`, so a computed answer
   carries on through the links after it. *A wrong answer on the way, fixed before it
   landed:* reading the bare property inside `resolve_bare_identifier` returned the getter's
   computed `int` as the whole answer -- `Code.ToString()` answered `7` (int) and
   `HResult.ToString().Length` `-2146233079`, the call dropped, the class the 2026-10-24
   `after_computed` fix recorded. `resolve_bare_identifier` keeps the read only for an operand
   (`HResult + 1`), which no chain reaches. **And the static route, measured: the same wrong
   answer, older** -- a bare computed static of the frame's class followed by a *call*
   (`Seven.ToString()`, `Seven => 3 + 4`) answered `7` (int): the 2026-10-24 fix carried a
   *member* after it (`Computed.Length`), but the binder's name root sent the computed value
   down the not-found path, which returned it as the answer. The binder now carries it on
   (`Carried::Computed`, a struct copy as `Carried::Copy`) or refuses by name when it cannot;
   `Seven.ToString()` answers `"7"`, `Seven.ToString().Length` 1. *Tests:* `corpus/BaseTypes` (new, the engine's
   only: `Failure : InvalidOperationException`, a TypeRef through System.Runtime; `Names :
   List<string>`, a TypeSpec) and `tests/inherited_members.rs`, three tests under `never`,
   `onRequest` and `always`, watch and REPL, every value the program's own; each failed before
   with Jellyfin's sentences word for word, and the `Seven` rows with the dropped call. `cargo test` 603 -> **606**. *Not done:* an
   inherited **static** property named bare from a derived class in another assembly
   (`read_static` still walks `find_on_class`, having no type); not met.

   **Built 2026-11-01 (osx-arm64), found on Jellyfin the same day: LINQ over a dictionary,
   extension methods as C# sees them, and a replay that read the program at the wrong
   moment** (`binder.rs` `inferred_type_of`, `better`, `extension_candidates`;
   `metadata.rs` `custom_attributes`; `funceval.rs` `checked_read`; `eval/memory.rs`
   `verified`, `fingerprint`; `session.rs` `run_type_initializer`). `Request.Headers.Any()` in an ASP.NET controller was refused as "ambiguous
   between" three copies of EF Core's internal `EnumerableExtensions.Any(IEnumerable)`, and
   `Request.Headers.Where(h => ..)` as CS0411; both oracles answer. *Three causes, and a
   fourth that the first three made reachable.* (1) **Inference to a constructed type:** an
   inferred type argument was turned into a type by name, and only a plain name had one, so
   `TSource = KeyValuePair<string, StringValues>` was not inferred -- nor on any `Dictionary`
   (`ages.Any()`, `.Where(..)`, `.First()`, all CS0411; the corpus had no LINQ over a
   dictionary). `Head<A, B>` is now built as the generic `Head`2` over its inferred arguments,
   `E[]` as an array, and the type built must render back to exactly the inferred name, so a
   name this cannot rebuild (a tuple, a type nested in a generic one) is still refused, never
   another type. (2) **Better conversion target between two references** (§12.6.4.7): only
   `object` was ranked below other reference targets; now a target that converts implicitly
   to the other, and not back, is better -- `IEnumerable<T>` over the `IEnumerable` it extends,
   which is how C# picks LINQ's `Any<T>` beside a non-generic `Any(IEnumerable)`. (3) **Only
   accessible extension methods** (§12.8.10.3): the scan took every `[Extension]` class in
   every module, and the framework ships internal ones with LINQ's exact signatures
   (System.Reflection.Metadata's `EnumerableExtensions.Select`: `Headers.Select(h => h.Key)`
   was "ambiguous" with it after (1) and (2)). A non-public class or method in another
   assembly is now not a candidate unless that assembly names the frame's in an
   `[InternalsVisibleTo]` (read with `custom_attributes`, which enumerates an attribute
   applied more than once). **C#'s rule, only extensions whose namespace is in scope, was
   decided by the user 2026-11-01 ("yes, as C# does") and built 2026-11-02 (linux-x64;
   `binder.rs` `extension_scopes`, `ExtensionGroups`, `resolve_in_sets`; `eval/mod.rs`
   `frame_namespaces`).** A candidate's class must be in the frame's namespace or one
   enclosing it, in a namespace a `using` or `global using` in force at the frame imports, or
   be a type a `using static` names; an alias (`using L = System.Linq;`) brings in none. And
   the candidates are **searched one set at a time** (§12.8.10.3), the first set in which a
   method applies answering: the frame's namespace, then its declaration's `using`s, then
   each enclosing namespace and the `using`s at that level, out to the global namespace,
   then any import scope left over. That is the order Roslyn's expression evaluator, which
   Visual Studio and vsdbg use for C#, builds (`CompilationContext.CreateBinderChain`,
   dotnet/roslyn, MIT, read 2026-11-01 and -02): it pushes the frame's namespace chain, then
   pops it outermost first, pairing the *last* import group with the global namespace and
   the first with the innermost, so innermost-first the n-th PDB import scope belongs to the
   n-th namespace level; with no import records it binds against the containing namespaces
   alone, and so does this (and a `[DebuggerDisplay]` fragment's type scope, which has no
   `using` in force). **Measured on what Roslyn emits** (2026-11-02, the built PDBs): a
   file-scoped `namespace Extensions;` gets three import scopes -- the namespace's (empty),
   the file's with the project's global usings *merged into it* (`System.Linq` beside the
   file's own `System.Collections`), and an empty root; `namespace ExtensionScopes.Inner;`
   gets four, one a namespace level plus the root. So the pairing holds on every corpus file,
   and a global using is searched with the file's, as C# says. *What it changes:* a file
   without `using System.Linq` has no LINQ in the debugger (CS1061, as the compiler says);
   and an extension in the frame's own namespace **hides** an imported one rather than being
   compared with it. **That overturned a line of this entry's own test:** `corpus/Extensions`'s
   `Untyped.Any(IEnumerable)` is in the frame's namespace, so the compiler binds
   `numbers.Any()` in `Main` to *it*, not to LINQ's `Any<T>` (the built IL: `call
   Extensions.Untyped::Any`) -- `extension_calls.rs` said the opposite, and both answer `true`,
   which is why nothing caught it. Cause (2) above is still right within one set (LINQ's
   `Any<T>` beside a non-generic `Any` imported from elsewhere); the corpus did not show it.
   Where every set refuses, the refusal is the one resolution over all of them gives, in the
   words it always had. *Not covered:* a `using` inside a namespace *declaration* nested in
   another (no corpus file has one; the pairing above covers it as Roslyn does), and an
   extern alias's namespace (`AssemblyNamespace`) is taken as the namespace in any assembly.
   *Tests:* `corpus/ExtensionScopes` (implicit usings off) and `tests/extension_scopes.rs`:
   `numbers.Sum()` is the namespace's own `Local.Sum` (-1) beside LINQ's identical signature,
   in `Main` and in a nested namespace's file; `Max` through the file's `using`; `Shout`
   through `using static`; `Twice` through a `global using`; `Whisper`, public and loaded but
   never imported, refused; `Max`, `Where` refused in the file without `using System.Linq`.

   (4) **The stale read, a wrong answer.** With (1)-(3), `Request.Headers.Last().Key`
   answered **`null`** (the program's answer `"User-Agent"`) and
   `Headers.Select(h => h.Value.Count).Last()` `0` (1). Kestrel's header enumerator is a box
   `GetEnumeratorFast` makes in the program (it writes the headers' enumerator cache), and
   its `MoveNext` stores into that box, so each `MoveNext` is escalated as a writing frame and
   made, one a round. Every replay then runs from the top against the program as it is
   *now*: the interpreted `Current` between two memoized `MoveNext`s reads the box as the
   latest made call left it -- after the last one, `default`. `TryGetLast` copies `Current`
   before the final `MoveNext` and returns the copy, so it returned the cleared pair. This
   is the hazard the steps-1-and-2 entry above names ("a call with a side effect on what the
   interpretation read before it"); the ordinal check catches it only when the control flow
   changes, and here every replay makes the same calls in the same order. A `Dictionary`
   does not show it (its enumerator is interpreted whole; nothing is made). **Now: a replay
   checks its reads** (`funceval::checked_read`). Every read of the program the interpreter
   makes in a replay -- a field, an element, an unbox, a static -- is remembered in run order
   with a key (which read) and a fingerprint (what it answered); a frame answered whole drops
   the reads made inside it, as it drops its calls, and a type initializer run between rounds
   drops them all. The next round compares its n-th read with the n-th remembered: the same
   answer agrees; a different key means the round took another path, and nothing after is
   compared; **a different answer where the first was a value is stale, and refused by name
   and settled** ("... was changed by a call this evaluation made in the program after the
   code read it ('X' is the last one made): ... refused rather than answered from the wrong
   moment" -- no outer frame is offered, it would be made against the program in the same
   state; since 2026-11-02 one is, where it would not be: below, "Built 2026-11-02"); a different answer where the first was the type's **default** is a cache a made
   call filled (`m_signature ??= ..`, an `AppContext` switch), harmless, and the reads from
   there are remembered afresh. A static never refuses: statics are where caches live, and a
   static read is kept only to notice a changed path. An object is fingerprinted by what a
   collection cannot move -- present, a string's text, an array's length -- **not by
   address**: a made call may collect (measured, the first version refused
   `RuntimeMethodInfo.m_signature`, a cache written once, read at two addresses). *Built in
   three tries, two of them measured wrong:* a guard keyed to the object a writing frame
   stored into refused every caching getter the design makes on purpose (`TargetSite`,
   `CultureInfo.Calendar` under `DateTime.ToString`, `Delegate.Method`); and **answering the
   remembered values instead of comparing them killed the debuggee** -- a round whose path
   had drifted (an escalated getter had cached a static) handed a pointer-sized number from
   another read to a call made in the program. So nothing is answered from the remembered
   reads. *Not covered:* a field a call points at another object (no address, no type name
   compared), a value that a made call changes from its default (a counter from 0), and
   reads outside the interpreter (the binder's own walk). *The price:* enumerating more than
   one element of a program-held enumerator whose `MoveNext` writes, and reading it between,
   is refused (`Headers.Count(h => ..)`, `Headers.Any(h => ..)` -- which answered `true`
   before by reading the final state); a single element answers (`Headers.First()`,
   `Skip(2).First().Key` `"User-Agent"`). *To answer them,* a replay would answer the
   remembered reads, holding each object read as a strong handle so a collection cannot move
   it, and stop answering at the first changed key -- the user's to decide (a handle a read is
   the cost). *What Visual Studio does* (the user asked, 2026-11-01; public sources only,
   vsdbg is never decompiled): it compiles the expression to IL with Roslyn (Concord's
   `IDkmClrExpressionCompiler.CompileExpression`) and runs it with an IL interpreter, making
   calls in the program where it does not interpret. The `nse` specifier is documented as
   "Evaluates the expression with 'No side effects'. If the expression can't be interpreted
   and can only be resolved by an evaluation (such as a function call), you will see an
   error instead" (Microsoft Learn, "Format specifiers in C#"). Its result flags include
   `SideEffect`, `ILInterpreter` and `UnflushedSideEffects` (Roslyn's copy of
   `DkmEvaluationResultFlags`), and a compiled expression marked `PotentialSideEffect` is
   not evaluated "automatically ... without user interaction" (ConcordExtensibilitySamples
   wiki, "CLR Expression Evaluators"): the Watch window's refresh icon. **Not in the public
   record:** whether the interpreter steps into `Enumerable.Last` or makes it whole as one
   call, and whether anything is re-run. A measurement settles what it answers (NEXT.md's
   handoff block: `countdown.Last()` in Visual Studio). A third option follows from how a
   debugger that makes calls works: on a stale read, make the frame that took the
   *collection* whole in the program (`Enumerable.Last(headers)`). That answers `Last()`;
   a lambda the expression wrote still cannot be passed in. **Decided by the user
   2026-11-01: this one. Built 2026-11-02 (linux-x64)** (`eval/memory.rs` `stale_bars`,
   `verified`, `answered`; `funceval::last_ordinal`). A stale read no longer settles: it
   names the object read and, if one did, the call made in the program that first handed
   that object to the run (`from_call`, noted where a memo answer interns an object the run
   had not met). The refusal then travels out as any other, and a frame is let through to
   be made whole only if **the object was made by a call inside it** (the frame was entered
   at or before that call's ordinal, so made whole it makes the call again and gets an
   enumerator of its own) and **it does not take the object** (or a pointer into it). The
   frame must also pass escalation's own rule, so a lambda the expression wrote, an
   iterator the interpretation built and an `out` argument (`TryGetLast`'s `found`) are
   passed over as before; where nothing is let through, the stale sentence is the answer
   word for word (no "the call it was reached from" clause). The mode, the budget and the
   offer are escalation's: made under `always` and by a `repl` request under `onRequest`,
   never under `never`, and a watch under `onRequest` makes nothing, so it never reaches a
   stale read (it offers the writing `GetEnumerator`). **Why "no outer frame is offered"
   was right for `countdown`:** its one ticker is what `Countdown.GetEnumerator` reads out
   of a field, so `Last(countdown)` made whole gets the same ticker, already advanced by the
   `MoveNext`s this evaluation made -- "made against the program in the same state". *The
   rule as first framed* (any outer frame whose arguments are program values and do not
   include the advanced enumerator) **measured wrong:** `countdown.Last()` answered `1`, but
   only because the last element is the last one left; `countdown.Max()` answered `1` and
   `Sum()` `1` where the program's answers are `3` and `6`. So `countdown` stays refused,
   and the corpus has `Rounds`, a collection that follows the `IEnumerable` contract (a new
   ticker per enumeration) and whose `GetEnumerator` writes (an enumeration count), so it
   is made in the program as Kestrel's `GetEnumeratorFast` is: `rounds.Last()` `1`,
   `Max()` `3`, `Sum()` `6`, under `onRequest` (repl) and `always`. *Found on the way:*
   `Enumerable.Last<int>` made whole was refused as "returns a struct" -- `T` = `int` as
   this engine builds it is `System.Int32` typed `VALUETYPE` (the case
   `types::primitive_element_type` documents), so `struct_return` now takes a primitive's
   class as the primitive. *The cost:* this is not one call, as in Visual Studio. Before
   the read goes stale the evaluation has made `GetEnumerator` and every `MoveNext` up to
   it, and the frame made whole enumerates again: `rounds.Enumerations` is `2` after one
   `rounds.Last()` (one abandoned enumerator two `MoveNext`s in, and the one `Last` made),
   where one real call leaves `1`. *Not covered:* a call made in the program that hands
   back an object the program goes on holding -- a `GetEnumerator` that returns an
   enumerator it keeps, a getter that caches what it made (`_x ??= new ..`) -- which a later
   made call then advances: "first handed to this run by a call" cannot tell a fresh object
   from one the program keeps, and the frame made whole would get it again, advanced, as
   `countdown`'s would (no corpus case; a C# iterator that returns itself is refused, since
   the frame takes it).
   Kestrel's `Headers.Last().Key` (`"User-Agent"`) is the case this was built for and was
   **not run** here (no Jellyfin on the cloud box): its enumerator is a box
   `GetEnumeratorFast` makes in the program, which is the shape `Rounds` reproduces. *Tests:* `corpus/Extensions`
   (new, the engine's only) and `tests/extension_calls.rs`: LINQ over a dictionary, an
   accessible non-generic `Any` beside LINQ's, System.Reflection.Metadata loaded, and
   `Countdown`, a program-held enumerator that writes to itself (`Last()` would answer 0
   where the program's answer is 1; refused now, `First()` 3; `Max()` and `Sum()` refused
   too, the rows that caught the rule as first framed), and `Rounds` (2026-11-02: the frame
   made whole, the enumeration count, a second evaluation answering the same, `Where` with
   a lambda still refused, nothing made by an `onRequest` watch or under `never`).

   **Built 2026-11-02 (linux-x64): speed on a real application -- the evaluator's own scans,
   not the calls** (`module.rs` `Modules::find_type`, `Module::extension_methods`;
   `metadata.rs` the row cache; `eval/getter.rs` `listed_on`; `eval/mod.rs` `primitive_of`;
   `binder.rs` `argument_of_value`; the trace's timestamps, `session.rs` `trace`). Jellyfin
   measured an evaluate that makes a call in the program at ~3x the oracles (116-133 ms
   against 35-45), and the corpus did not show it. Jellyfin could not be built on the cloud
   box, so `difftest/tools/bench_web.py` stands in: a small ASP.NET controller app, Jellyfin's
   `SystemController` shape (an interface-typed service, `ControllerBase` members, a request's
   headers). **It reproduced the gap and showed what grows with it:** `Environment.MachineName`,
   one call into native code, cost 4 ms at a corpus stop and 23 ms here; `_appHost.HttpPort` 21.7
   ms against netcoredbg's 3.9; `Request.Headers.Any()` 103 against 15. **The calls were not the
   cost.** The trace (`HEXDBG_TRACE`, now with milliseconds) put a made call at 0.2-0.3 ms, its
   setup at 0.7, the re-walk of the stop's frames after it at 1.8, and the replay rounds'
   *interpretation* at 5-10 ms each. **callgrind** (`--instr-atstart=no`, switched on at the
   stop; the debuggee is another process, so only the adapter is measured) found where, all of
   it scans whose size is the application's:
   - **`Modules::find_type`** asked every loaded module's metadata in turn (`FindTypeDefByName`,
     nested names split from the right) about a thousand times an evaluation: 37% of its
     instructions. Now cached by name, emptied when a module loads or unloads.
   - **`getter::listed_on` was quadratic**: each property row asked `find_on_type_def`, which
     enumerated every property again -- 8,512 calls, 37%. It came from *describing* values on
     the way (a child count for a `namedVariables` nobody reads): `primitive_of` described an
     extension call's receiver to learn it is not a primitive, and `argument_of_value` to read
     its type's name -- rendering a `[DebuggerDisplay]` or a `ToString()` on the way, whose
     `Type =` is not a type a binder can use. Now one pass, and an object of a class or an
     array is neither described by `primitive_of` (never a primitive) nor by
     `argument_of_value` (named by its type).
   - **The extension scan** asked each type of each module for `[Extension]` on every call with
     a receiver its type did not answer: 46% once the first two were gone. Now each module's
     extension methods are read once, by name (not for a dynamic module).
   - **Metadata rows** (`method_props`, `property_props`, `member_ref_props`,
     `type_ref_full_name`): the virtual-dispatch walk alone asked `method_props` 14,652 times,
     each a COM call and a UTF-16 conversion. Now cached by token, as `type_def_full_name`
     already was (not for a dynamic module, whose rows can change).
   11.4 G instructions for the bench's evaluations became 1.0 G. **Measured after** (a quiet
   box, ms, median of 9; netcoredbg, sharpdbg in brackets; COMPARISON.md has the table):
   `_appHost.HttpPort` 23.4 -> 9.2 [4.1, 4.9], `Request.Path.Value` 12.8 -> 5.3 [6.8, 5.7],
   `HttpContext.Request.Headers.Count` 42.1 -> 13.0 [9.8, throws], `Request.Headers.Any()`
   105.9 -> 16.2 [an exception, 6.6], `Request.Headers.First().Key` 117 -> 18.8 [refused,
   11.3], `Environment.MachineName` 24.9 -> 5.4 [refused, 4.9]. *Left:* the frames
   re-walked after every call (~17% now, nearly all the runtime's: measured with a throwaway
   trace, the **first** frame access after a `Continue` costs ~1.3 ms on this stop --
   `GetActiveFrame` alone -- and a whole 46-frame walk right after it 0.27 ms, so a partial
   re-walk saves nothing; describing a frame whose method and offset have not changed is now
   skipped). An oracle that makes one getter never touches a frame again; a replay's next round
   does. Removing it would mean rounds that read the frame's values from handles kept across the
   call instead of from the frame -- `frames::locals` is read at eight sites, statics and the
   thread through the frame, struct locals in place -- a redesign, ~1.3 ms a call, not started; the virtual-dispatch walk's own
   work (`override_on_type`, ~20%); and the replay itself, which interprets an expression with
   n calls n+1 times -- `_appHost.HttpPort` interprets deep into `Microsoft.Extensions.
   Configuration` twice before making the getter whole, where an oracle makes it at once. And
   `Headers.Count` makes `Popcnt.X64.IsSupported` and `PopCount` in the program (two of its four
   calls): the `Isa.IsSupported` family is the user's call (NEXT.md). Not re-measured on Jellyfin.

   **Built 2026-11-02 (linux-x64, an agent worktree): a struct a call made in the program
   returns** (`eval/memory.rs` `struct_return`). Until now a frame escalation offered was
   passed over when it returned a struct ("returns a struct, which a func-eval's answer
   cannot be held as"), and so was a leaf call, so a getter behind a `lock` that returns a
   `KeyValuePair` was refused under every mode, and `Request.Headers.Last().Key` (the entry
   above on the stale read) could not be made whole at all: `Enumerable.Last<KeyValuePair<..>>`
   returns a struct. **What a func-eval hands back for a struct is already a copy held by a
   strong handle.** The runtime boxes a value-type result itself (`funceval.cpp`
   `UnpackFuncEvalResult`, "saving a boxed VC return value") and puts a strong handle on the
   box (`m_vmObjectHandle`); the result type it reports is the boxed class, so
   `CordbEval::GetResult` answers that handle exactly as it does for an object, and
   `session::kept_answer` already kept it (`Answer::Object`) -- an enum's answer has come back
   this way since step 3, and `answered_value` reads it with `to_stack`, which unboxes. So the
   copy a held struct needs -- every reference in it under a strong handle, primitives by value,
   nested structs whole -- is the runtime's box: made for this evaluation alone, reachable from
   nothing in the program, never written by it, every reference in it held by the box and so
   by the handle, and read again into the interpreter's own struct copy (`Value::Struct`, shown
   read-only by the 2026-10-24 rule) in each replay round, after the `Continue` that preceded
   it -- so no reference a round is handed is one a call made since could have moved. Nothing
   new is allocated, and nothing is written back: a member read on it (`.Key`) is the
   interpreter's, on its copy. The handle is disposed when the request ends, with the memo's
   other answers (`ReplayGuard`). **So the rule became narrower, not new:** `struct_return`
   now refuses only (a) a struct **a method with no IL body** returns -- an FCall, a QCall, a
   P/Invoke; the 2026-10-20 measurement that put the rule in (an FCall's
   `RuntimeMethodHandleInternal` read back as native garbage, the next call made with it took
   the program down) was such a call, and its sentence is unchanged; (b) a **ref struct**
   (`[IsByRefLike]`: `Span<T>`, `ReadOnlySpan<T>`), by name -- it may point into the frame the
   call ran on, and a byref in a heap box is a pointer no GC reports; (c) a **hardware vector**
   (`System.Runtime.Intrinsics.*`, `System.Numerics.Vector<T>`/`Vector2-4`), by name, returned in
   vector registers, whose copy-out is not measured; (d) a struct that **holds nothing but
   unmanaged pointers** (`void*`, `MethodTable*`: the runtime's `TypeHandle`), by name -- an
   address into the runtime the interpreter neither reads through (the `MethodTable*` wall) nor
   can hand to the FCalls that take one. (d) was found by the suite, not foreseen: without it
   `TypeHandle.TypeHandleOf<string>()` (an IL body, reached inside `String.FastAllocateString
   (int)` when a `ValueTuple`'s presentation builds a string) was made whole, bought nothing
   (`FastAllocateString(MethodTable*, int)` is refused next, by name), and under `onRequest` 5
   listing rows in `generics` (`plain`) and `nodeviews` (`pq`'s nodes) became an offer of it
   (`<not evaluated: this needs a call to '..TypeHandleOf' ..>`) where they had shown
   `{System.ValueTuple<int, string>}`, netcoredbg's rendering; with (d) both scenarios are
   green with no entry touched. Modes, offers, the budget and the memo are
   escalation's, unchanged: `never` makes nothing and keeps its old sentence word for word.
   *Measured:* `corpus/Extensions` `Ledger` (getters behind `lock (object)`; each counts its
   runs in `Reads`) and `Tally` (`Rounds` over `KeyValuePair<string, int>`), under `always` and
   `onRequest` (repl): `ledger.Best()` `{[bob, 42]}`, `.Key` `"bob"`, `.Value` `42`, one `Best`
   made per evaluation; `ledger.Top` (a struct of the program's own: a string, an int, a nested
   struct) `.Label` `"bob"`, `.At.Y` `4`; `ledger.Found()` `27` and `ledger.Missing()` `null`
   (`int?`: the runtime boxes a true `Nullable<int>` for a result, `funceval.cpp` "one of those
   places we use true boxed nullables", read as the struct; `.HasValue` `false`);
   `tally.Last().Key` `"cy"` (two enumerations an evaluation, as `rounds`); `ledger.Window()` (a `ReadOnlySpan<int>`) and `ledger.Lanes()` (a
   `Vector128<int>`) refused by name, not run; an `onRequest` watch offers `Best` and makes
   nothing; `never` as before. **`bench_web`** (`--arms hexdbg`, repl): `Request.Headers.Last().Key`
   **`"Accept-Encoding"`** (refused before), `Request.Headers.Last()` `{[Accept-Encoding,
   identity]}` -- sharpdbg answers the same (`"Accept-Encoding"`, `[Accept-Encoding,
   identity]`); netcoredbg cannot parse `.Key` after a call and answers `Last()` with a
   `TargetParameterCountException`. (The handoff guessed `"Connection"`: that is the first
   header, `First().Key`, which hexdbg and sharpdbg agree on.) 30 ms median (min 29) against
   sharpdbg's 58 (min 11), three round trips: sharpdbg makes `Last` once; hexdbg makes
   `GetEnumeratorFast`, the `MoveNext`s up to the stale read, then `Last` whole, as the
   stale-read entry says. *Cost:* none measured beyond the calls
   made; `struct_return` adds one custom-attribute lookup per candidate frame that returns a
   struct. *Tests:* `tests/extension_calls.rs`
   `a_struct_a_call_made_in_the_program_returns_is_answered`, failing with the change off
   (every row refused, "returns a struct"). `cargo test --release` **621 of 621** (620 + 1).
   **Whole suite 46 of 46 green, nothing triaged** (the first full run, before (d), re-opened
   the 5 rows (d) closes; a second had one row in `stepping`, netcoredbg/net10.0 against
   netcoredbg/net9.0 -- the oracle's `continue` timing out at 30 s under load, no hexdbg arm
   in the pairing -- green alone and in a third full run); `test_diffing` all controls pass. *Not covered:* a
   struct a no-IL method returns (still refused; the measurement stands, not re-made); a
   hardware vector (refused by name, not measured either way); a struct of the program's own
   holding only unmanaged pointers is refused with the runtime's (conservative; no corpus
   case); a struct answer is not marked as made by its call (`from_call` marks only an
   object), so a stale read of an object reached through a returned struct is barred by the
   "read out of the program" branch, the conservative one; not run on Jellyfin. *Found on the
   way, not this change's and not fixed:* `x ?? 5` where `x` is a method call returning `int?`
   is refused as CS0019 ("Operator '??' cannot be applied to operands of type 'int?' and
   'int'") whether the call is interpreted (a plain `int? Plain() => null`, measured) or made
   -- `binder.rs` `coalesce_rule` does not see a call's result as a `T?`, where C# allows it.
   (Fixed the same day, the next entry.)

   **Built 2026-11-02 (linux-x64): a `T?` a call returns is an operand, and an operand C# does
   not evaluate makes no call** (`eval/binder.rs` `side_of_arg`, `evaluate_as_value` ->
   `Leaf`; `eval/mod.rs` `lifted_of_copy`, `DebuggeeLeaves::static_operand`; `eval/fold.rs`
   `skipped`; `funceval::not_evaluated`). Two bugs, the second found while checking the first.
   **(1)** A call that returns `int?` hands the walk a copy of the `Nullable<int>`
   (`Carried::Copy`, `nullable`). `side_of_arg` read that copy -- or, with no value, the null it
   showed as -- as a non-nullable `int` (or the `null` literal), so `??` refused it as CS0019;
   and with that fixed, the fold refused it as it refuses every struct copy, so no operator took
   one (`ledger.Peek(2) + 1`, `== 27`, `-x`, `?:`). Now `side_of_arg` asks the operand's type
   name first, and the fold's call leaf takes a `Nullable` copy as the lifted operand a local
   `int?` always was (`lifted_of`, 2026-10-26), so the lifted rules (section 12.4.8, 12.15) answer it.
   **(2)** The fold evaluated **the operand C# skips** -- the right of a `&&`/`||` that
   short-circuits, the `?:` branch not taken, the right of a `??` whose left has a value --
   for its type, like any other; a call it needed was then made in the program. Measured on
   `corpus/Extensions` `Ledger` (getters behind a `lock`, made; `Reads` counts them), under
   `always`: `ledger.Reads > 100 && ledger.Best().Value > 0` answered `false` and left `Reads`
   at 1 (C#: 0); `ledger.Reads < 100 || ledger.Best().Value > 0`, and both `?:` shapes, were
   refused with the stale-read sentence -- `Best` made, then `Reads` read again as changed;
   `ledger.Peek(2) ?? ledger.Best().Value` made `Best` for nothing. (The binder's own `??` path
   was already lazy; the fold's, which the lifted `??` takes, was not.) Now such an operand is
   read under `funceval::not_evaluated`: no call is made, recorded or offered in it (`replaying`
   answers false, so a call the interpretation cannot make is refused as under `never`), and
   what it notes is dropped. Where it then fails for want of a call, its type comes from
   declarations (`static_type_name`, the throw-type walk's typer of 2026-10-31) and it stands
   as a placeholder of that type -- a `T?` with no value, a null `string`, a `T`'s zero, never
   a constant -- which only ever types the whole: `ledger.Reads < 100 ? 1 : ledger.Found()` is
   `1` as an `int?`, `ledger.Reads < 100 || ledger.Best().Key` is CS0019 against `string`.
   Everything the interpreter can read with no call is read exactly as before, so no answer
   that needed no call changes. Also, the CS0019 for a `&&`/`||` that short-circuits names a
   null `string` operand `string`, not `<null>` (`Operand::ty`). *Tests:*
   `tests/extension_calls.rs`
   `a_nullable_a_call_returns_is_an_operand_and_a_skipped_operand_makes_no_call`, every row
   C#'s; each of its `??`/operator rows and its `Reads` counts failed before (measured by
   probe). `cargo test --release` **622 of 622**. *Not covered:* a lambda body's skipped
   operand that names the lambda's parameter is not typed from declarations (the frame's typer
   would look the name up in the frame): it is read with no call made, and refused where it
   needed one; one that names none is typed as at the root (`LambdaLeaves::static_operand`);
   the binder's user-defined operators (`operator_as_value`) are not
   short-circuit operators; `?:`'s CS0173 sentence for `int` against `string` is the fold's
   older "Operator '?:' cannot be applied ..." (unchanged).

   **Built 2026-11-02 (linux-x64): `?:` over two primitive branches is typed as C# types it,
   and the widenings below `int` exist** (`eval/primitive.rs` `branch_type`, `convert_to`;
   `fold.rs` and the binder's lambda-body typer both call `branch_type`). Found writing the
   entry above: `?:` took the *binary promotion* of its two branch types, so `true ? (byte)1 :
   (short)2` answered `int` (C#: `short`), `'a' : (ushort)4` `int` (`ushort`), `5 : 6u` `long`
   (`uint`), `8UL : 1` was refused (`ulong`), `(sbyte)1 : (byte)2` answered `int` (CS0173), and
   the refusal said "Operator '?:' cannot be applied ..." where the compiler says CS0173's
   sentence (as the lifted `?:` already did). Now Roslyn's rule (`BestTypeInferrer`, section
   12.18): each branch's type is a candidate, kept where both branches convert to it -- an
   implicit numeric conversion, or a constant's constant conversion -- and of two kept, the one
   the other converts to; none is CS0173. Every row was compiled with the .NET 10 SDK on this
   box (with `var`, so no target type hides a CS0173). Under it, a gap in the conversion table
   itself: `implicit_numeric_conversion` asked `convert_to`, which had no arm below `int`
   (binary promotion never needs one), so `byte`/`sbyte` -> `short` and `byte`/`char` ->
   `ushort` -- all implicit in C# (section 10.2.3) -- read as no conversion; its own test said so
   ("not this fix's", 2026-10-24). Both arms added; the same table answers overload
   resolution, where a `byte` argument now reaches a `short` parameter, as in C#. *Tests:*
   `fold.rs` `a_conditional_takes_the_branch_type_both_convert_to` (11 typed rows, 5 CS0173),
   `primitive.rs` `one_width_unsigned_does_not_reach_signed` extended (4 widenings yes, 4 more
   pairs no). The two `?:` typers (the fold's and the binder's) were near-copies with different
   bugs (`2 : (byte)1` was `byte` in the binder's); now one function.

   **Built 2026-11-02 (linux-x64): the C# compiler as an oracle for the primitive layer**
   (`difftest/tools/compiler_sweep.py`; hexdbg's side `engine/tests/compiler_sweep.rs`,
   ignored). ~5,100 expressions over primitive constants -- every pair of 16 constants under 12
   binary operators; unary operators, every cast (checked and `unchecked`), string
   concatenation, `?:` over every pair, lifted operators over `T?` -- are compiled with the
   .NET SDK on the box (a refused line is its CS code; one that compiles prints its *static*
   type, `typeof(T)` of a generic lambda, and its value) and evaluated by hexdbg at a stop;
   every disagreement is printed by class. The operators set agreed on the first run apart
   from CS0220 (the deliberate unchecked-constant divergence above). The rest found two bugs,
   both fixed: **`&`, `|`, `^` over a floating operand** -- `binary_numeric_type_with`'s
   "no floating overloads" flag chose only the error code and still answered `float`, so the
   value step alone refused `-7 & 1.5f`, and a lifted operand with no value never reached it:
   `((int?)null) & 1.5f` answered a `float?` null, and `((int?)7) & 1.5f` named its operand
   `int` -- now CS0019 at the type step; and **a lifted ambiguity** -- `((int?)null) + 9UL` was
   CS0019, now CS0034 ("is ambiguous on operands of type 'int?' and 'ulong'"), as `-7 + 9UL`
   always was. (`?:`'s typing, the entry above, was the first thing it would have caught.)
   **A third set, `locals`** (5,100 expressions over one local of each primitive type, which
   `corpus/Extensions` now declares at its `main` stop and the tool declares again on the
   compiler's side): no constant conversions, the runtime's unchecked arithmetic, its
   `DivideByZeroException`. Two more, fixed: **a lifted shift by a `uint`/`long`/`ulong`**
   (`vni << vu` answered an `int?` null; `binary_type` took any integral count, and only the
   value step knew a count must convert to `int`) and **a cast from `T?` that does not exist**
   (`(bool)vni` threw the no-value `InvalidOperationException`; C# refuses it as CS0030 before
   any value, as `(bool?)vni` already was). A throw compares as a throw: hexdbg presents it as a
   value typed `declared {thrown}`, the tool reads that.
   **A fourth set, `calls`** (1,216 expressions: `Math.Max`/`Min`/`Abs`/`Sign`/`Round`,
   `CompareTo`, `Equals`, `ToString`, `GetHashCode`, `Convert.*` over the typed locals; run under
   `always`, because a CoreLib body reads statics and meets JIT placeholders, which `never`
   refuses by design). One bug, fixed (`binder.rs` `to_stack`): **a live primitive argument was
   not converted to its parameter's type** -- the comment said the CLR stack widens, which it
   does only within int32 -- so `Math.Max(vl, vi)` handed `Max(long, long)` an int32 ("comparing
   a 64-bit integer with a 32-bit integer"), `Math.Max(vu, vl)` would have sign-extended nothing,
   and `Math.Max(vi, vm)` handed `Max(decimal, decimal)` an int32 for a decimal -- ~120 rows. Now
   a live C# primitive reaching another primitive's parameter goes through `primitive::convert`,
   as a computed one always did. Overload *choice* agreed everywhere (the CS0121 ambiguities
   included); one expected pair: Roslyn's CS7036 for `vni.CompareTo(vsb)` names an extension it
   chose to report (`MemoryExtensions.CompareTo`), hexdbg says CS1501 -- both "no applicable
   overload". *Test:* `extension_calls.rs` `a_primitive_argument_is_converted_to_its_parameter`
   (fails with the fix reverted, under `always` too).
   **A fifth set, `strings`** (231 expressions: string and char methods, parsing, format
   strings, interpolation, `string.Format`/`Join`; under `always`). No wrong answer; refusals
   only, and two changes from them. **A string the evaluation holds is a receiver**
   (`binder.rs` `computed_receiver_type`): `"abc".ToUpper()`, `.Trim()`, `.IndexOf('o')`,
   `("ab" + vi).Length` were refused ("only ToString() is answered") though the interpreter runs
   CoreLib's string bodies on a string it built -- now bound on `System.String` as a computed
   number is on `System.Int32`; 63 more rows answer, all as the compiler does. **A `params` call
   is refused as what it is** (`resolve_overload`, `Metadata::is_params`): the expanded form
   (section 12.6.4.2) is not modelled, and `"a,b".Split(',')` and `string.Join(",", vi, vd)` were
   refused as CS1503/CS1501 -- as code C# rejects, though it compiles; now "'System.String.Split'
   takes a 'params' argument list, and a call in its expanded form ... is not evaluated". *Left
   (refusals, not wrong answers):* the expanded form itself (`[ParamArray]`, and C# 13's
   `params ReadOnlySpan<T>` overloads CoreLib now prefers); comparing two strings the evaluation
   built (`"abc".StartsWith("a")`); `localloc` (floating-point `ToString("N2")`); a format string
   under the program's culture (`$"{vd:F1}"`). (`"abc".Length` on a literal was Phase 1's refusal
   on its shape; a literal-rooted chain is the binder's now, `chain_of`, and answers 3. A member
   C# refuses on a literal -- `5.MaxValue` CS0176, `true.Length` CS1061 -- is refused with the
   binder's "only a live value has members", not the CS code: a refusal either way.)
   *Test:* `extension_calls.rs` `a_computed_string_is_a_receiver_and_params_is_refused_as_what_it_is`.
   *Expected and printed apart:* CS0220/CS0221 (constants are folded unchecked, deliberately);
   an out-of-range `unchecked` floating-to-integral constant (`unchecked((sbyte)1e20)`: Roslyn
   folds 0, hexdbg saturates to 127; C# leaves it unspecified -- not changed). *Final:* 11,452
   expressions over the four sets, nothing unexpected. *Tests:* `fold.rs`
   `a_lifted_operator_exists_only_where_its_unlifted_one_does`. It is a tool, not a gate: run
   it after changing `eval/primitive.rs` or `eval/fold.rs` (it needs the .NET 10 SDK).

   **Built 2026-11-13 (linux-x64): the expanded form of a `params` parameter** (C# §12.6.4.2,
   and C# 13's params collections; `binder.rs` `Form`, `resolve_overload`, `better`,
   `gathered_collection`). The entry above left it refused by name. Now a candidate with a
   `params` parameter is tried in its **normal form** first (the collection itself:
   `Count(pints)`, `Count(null)`) and in its **expanded form** only where the normal form does
   not apply, as a second `Bound` whose parameter list is the fixed parameters and then the
   element type once per gathered argument -- so applicability, type inference (§12.6.3.2
   reads each gathered argument against the element type) and betterness read it as any other
   list. Betterness gained what the two forms need, where the two lists these arguments meet
   are the same: a normal form over an expanded one (`Tell(string, object)` over
   `Tell(string, params object[])` for `Tell("x", 1)`; not `Wide(object)` over
   `Wide(params int[])` for `Wide(1)`, whose `int` is the better conversion); of two expanded
   forms the one declaring more parameters; and C# 13's, a span over an array of the same
   elements and `ReadOnlySpan<T>` over `Span<T>` -- which is what makes `string.Join(",", a, b)`
   the `params ReadOnlySpan<object?>` overload .NET 9 added.

   *The call is carried with the array the compiler would have built, and the array is the
   evaluation's.* Each gathered argument is converted to the element type as an argument is to
   its parameter (boxed for `object`, a constant narrowed) and the array is built **on the
   call's own interpreter heap** (`Interpreter::build_array`), as `new[] { .. }` written in an
   expression is -- question 8's stage 1, an object the evaluation builds and the interpretation
   consumes. Nothing is allocated in the program and no call is made for it: the whole `params`
   set below runs under `never`, and under the default `onRequest` a watch over
   `Gather.Count(1, 2, 3)` answers without an offer. A `params ReadOnlySpan<T>`/`Span<T>` is
   handed the span over that array, made by CoreLib's own `op_Implicit(T[])`, interpreted (the
   compiler gathers into an inline array on the caller's stack where the runtime has them and
   into a heap array where it does not; the callee is handed a span of the same elements
   either way). A zero-length array stands for the compiler's `Array.Empty<T>()`: the same
   contents, not the same object, which only a reference comparison inside the callee could
   tell.

   *What keeps the expanded form from answering for a call that is not one* -- each would have
   been a wrong answer, and each was measured against the compiler:
   - **Array covariance** (§10.2.8; `base_type_names_of_type`): a `string[]` handed to
     `params object[]` is the array itself, 3 elements, not an array of one array. A reference
     array is now assignable to the arrays of what its element is; `int[]` to `object[]` is not
     (one element, as C# says).
   - **The declared type decides the form, not the value's** (`Declared`, `by_declaration`).
     Overload resolution here reads a live argument by the type of the value it holds (the
     recorded leniency), which for any other parameter picks at worst an overload C# would
     have wanted a cast for. For `params object[]` it would pick another *call*:
     `Objects(pboxed)` with `object pboxed = pwords` is one element to C# and was 3 by the
     value's type; `Tell("x", pboxed)` is `Tell(string, object)`. So where a `params` candidate
     could take the last argument either way, its static type is asked (`static_argument`) and
     decides; where nothing types the expression and both forms would apply, the call is
     refused with that sentence.
   - **One argument that reaches a `params` span as the span** -- an array (`Ros(pints)`), an
     array of a derived element to a `ReadOnlySpan` (C# 14's span conversions), `null` (an
     empty span, through a null array -- until now a null reference pushed where a span is
     read, which answered a `NullReferenceException` the program does not throw), a `string`
     to `ReadOnlySpan<char>` -- or the collection by a user-defined conversion (`Count(basket)`
     with `implicit operator int[]`): C#'s normal form through a conversion that is not
     carried (`Form::Converted`). It takes part in resolution as applicable and is refused by
     name where chosen, or where it ties (C# 14 ranks a span conversion by rules not modelled:
     `BothObjects(pwords)` is the span overload to the compiler).
   - **A `params IEnumerable<T>`/`List<T>`** (C# 13), which the compiler fills by calls of its
     own: refused by name wherever the arguments could be its expanded form.

   *Measured: `compiler_sweep.py --set params`* (318 expressions over
   `corpus/Extensions/Params.cs`, which the tool compiles beside its own lines so both sides
   read one text; under `never`): 302 agree with the .NET 10 compiler -- values, static types
   and CS1503/CS0121/CS0411/CS1501 where it rejects -- **16 refused, no wrong answer**. The
   refusals: 9 normal forms through a span conversion, 3 through a user-defined conversion, 2
   `params IEnumerable<int>`, `Count(default)` (the `default` literal has no target type here),
   and `Kind(pobjects)` (an element of the program's `object[]` that is a boxed `int` reaches
   the interpreter's stack as the number: "comparing a 32-bit integer with an object
   reference", not `params`'). The first run of the set found three things that were not
   `params`' and were wrong, fixed with it:
   - **An interpreted type test on a value with no class of its own answered false**
     (`memory.rs` `is_assignable`): `x is string` on a string the program holds, `x is int[]`
     on its array, `x is object` on anything -- the walk starts at a class and a `string` or an
     array has none, so the body took the other branch and went on. `Gather.KindOf(pwords[0])`
     answered `"other"` (the program: `"string"`); no `params` in it. The binder's own `is`
     mapped these first (`is_instance_of`) and was right. Now a type is itself, everything is
     an `object`, an array is covariant in a reference element and carries its vector
     interfaces, and a `string` or a primitive is walked as its framework class.
   - **A string the evaluation holds reached no `object` parameter** (`computed_argument`):
     `Wide("s")` for `Wide(object)` was a false CS1503. It reaches what `System.String`
     reaches.
   - **Type inference took the first of several lower bounds** (`bind`): `Len(vi, vl)` for
     `Len<T>(params T[])` was CS0411; C# fixes `T` as the one bound every other converts to
     (§12.6.3.12), `long`. `Len(1, "a")` is still CS0411, as in C#.

   *CoreLib's own `params` methods* (42 more expressions in the `strings` set, under
   `always`): no wrong answer; the normal forms answer as before (`string.Join("-", pwords)`,
   `string.Concat(pobjects)`, `Path.Combine(pwords)`) and `" ab ".Trim()` gathers nothing. **The
   expanded calls a watch most often writes still do not answer on .NET 9/10** -- `Split(',')`,
   `string.Join(",", a, b)`, `string.Format` with four values: each now binds, as the compiler
   does, to the `params ReadOnlySpan<T>` overload, is interpreted, and stops at a wall that is
   not the binding's -- `localloc` (`Split`, `Format`, `Path.Combine`: 14 rows), the address of
   a field of a string the evaluation built (`Join` with a literal separator: 10), a JIT
   placeholder (`Unsafe.AsRef` in `Join(char, ..)`, `Type.get_TypeHandle` in `Concat` of five:
   4), the address of a copy (`Trim('x', 'y')`: 3). Escalation then cannot make the call in
   the program in its place: "its argument 2 is a copy of a struct the evaluation holds ... a
   field of it is a managed pointer the evaluation holds" -- the span. So of the nine rows of
   the original `strings` set that said `params`, eight are still refused, with the sentence
   of the wall they reach, and one answers (`"".Split(',').Length`, 1: the empty string
   returns before the `stackalloc`). The sweep over all six sets: **12,043 expressions, no
   wrong answer, 92 refusals listed** (11,683 and 51 before: one fewer of the old, and 26 of
   the 42 new CoreLib rows and the 16 above).

   *Still refused, and why.* (a) **A call that has to be made in the program with a gathered
   collection** (`basket.Locked(1, 2, 3)`, behind a lock; any CoreLib call above): the array
   exists nowhere in the program -- "its argument 1 is an object this evaluation built
   (section 8 question 8), which exists nowhere in the program" -- and making one there is an
   allocation the engine makes today only for a string, a box of a struct copy and an
   exception, each by a decision of the user's. Handed the program's own array the same call
   is made and answers (`basket.Locked(pints)` 3); under `onRequest` a watch offers that one
   and refuses the gathered one rather than offer what its expansion could not make. A
   gathered *span* cannot be handed to a func-eval at all. **Not decided here**:
   `wip/params-expanded-2026-11-13/README.md` has the measurements and the choices. (b) The
   uncarried conversions and `params IEnumerable<T>` above. (c) Optional parameters are not
   modelled (C# prefers `Split(params char[])` to `Split(char, StringSplitOptions = None)`
   by a tie-break this never reaches). (d) An array written in the call (`Count(new[] { 1, 2
   })`) is not an argument yet -- an object the expression built is a receiver only. (e) Two
   expanded forms of different element types with no argument to tell them apart are a tie
   (CS0121, as C# says of `Mixed()`); a span against an array of *another* element type with
   no argument is the same tie, where C# may have a rule -- not measured.
   *Tests:* `tests/params_calls.rs` (six; all fail with `takes_params` answering false),
   `corpus/Extensions/Params.cs`; `tests/common/build.rs` now rebuilds a corpus program when
   any of its `.cs` files is newer than its dll, not `Program.cs` alone (the first run of the
   new file ran the old dll). `cargo test --release` 633 of 633 (the six new); the whole suite
   46 of 46 with nothing re-opened (array covariance, the type test and the string's bases
   changed no row); `test_diffing` all controls pass. vscode-smoke not run: nothing under
   `crates/hexdbg` changed.

   **Built 2026-11-13 (linux-x64): three pointer walls -- `localloc`, a pointer along a
   string's characters, the address of an element of an array the evaluation built** (`cil`
   `interp.rs` `StackBlock`, `Text`, `moved`, `compare_pointers`, `load_number`;
   `ManagedPtr::Stack`/`StrChar`; `Memory::scalar`, `first_char_field`, `string_characters`).
   Option B3 of `wip/params-expanded-2026-11-13/README.md`: the walls the expanded `params
   ReadOnlySpan<T>` calls stopped at. `"a,b".Split(',')` and `"xyabyx".Trim('x', 'y')` answer.
   `string.Join(",", a, b)` and `string.Format` with four values **do not**: behind each wall
   is a JIT placeholder, and those stay refused (below).

   *What is modelled, exactly.* None of it is an address; each pointer is something the
   interpreter holds and an offset into it.
   - **A `localloc` block is bytes** (the one place the interpreter holds a layout: `localloc`
     is given a size and no type). Little-endian. A read or write of one number at the width
     the instruction names (`ldind.*`, `stind.*`), or the width of the one number a type is
     (`ldobj`/`stobj`/`initobj` of a primitive, an enum, a pointer type); a pointer moved by
     bytes (`add`, `sub`) or by elements (`Unsafe.Add<T>`, `T` a number) anywhere from the
     block's first byte to one past its last; two pointers into one block compared, ordered
     (`clt.un`, what C# emits for `p < end`) or subtracted; `conv.u`/`conv.i`, which leave
     the pointer what it was.
   - **A string's characters** are the string and an index, `0..=Length` (the last is the
     terminating NUL every CLR string carries). `ldflda _firstChar` on a string the evaluation
     holds as text makes one (`GetRawStringData`, so every span over a literal), and
     `Unsafe.Add` makes one of the `_firstChar` field pointer of a string the *program* holds
     once it is moved off the first character -- `String.get_Chars`, `span[i]` over a live
     string. Read-only. Moved by whole characters only; compared and ordered within one
     string. A character of a program string still has the program's address for `fixed`.
   - **An element of an array the evaluation built** keeps its pointer through `conv.u`
     (`fixed (char* p = &MemoryMarshal.GetReference(span))` over a gathered `params` array:
     `Trim`), is moved by `add`/`sub` in whole elements, and is read by `ldind` at the
     element's own width.

   *What is refused, each by a sentence that names it:*
   - **`localloc` memory read before anything wrote it, where the method's header does not
     zero locals** (III.3.47). The flag is read from the method header in the image
     (`cil::header::Header::init_locals`, `Body::zeroes_localloc`); CoreLib is compiled with
     `[module: SkipLocalsInit]`, so there the read gives whatever the stack held. Measured:
     the compiled `Stack.Unwritten()` printed 32669. A byte is known once a store wrote it;
     a read covering one unknown byte is refused.
   - A move that leaves the block, the string or the array; a read or write that runs past
     the end; a move or a read that lands inside a value (`ldind.u1` through a `char*` into a
     string or a built array: a reinterpretation of bytes the interpreter does not hold).
   - **Any use of such a pointer as a number**: `conv.u8`, `and`, `mul`, a comparison with
     an integer, an ordering against a pointer into something else. Equality of two pointers
     into different things is `false`, except where it is not knowable: one past the end of
     one `localloc` block against another block, and two strings the evaluation holds with
     the same text (one object or two: a `Value::Str` has no identity).
   - A pointer into a `localloc` block after the frame that made it has returned.
   - Anything that is not one number in a block: a struct (no layout), a reference, a
     pointer the evaluation holds. A block of zero bytes (III.3.47 leaves its pointer
     unspecified). A write into a string. `cpblk`/`initblk`/`cpobj` are still not
     implemented.
   - Still "the address of a copy": `conv.u` on a pointer to a local, an argument, a field of
     a struct the evaluation holds (`vd.ToString("N2")` now stops there, at "pointer
     arithmetic on a managed pointer to a field").

   *An extension of two admitted placeholders, for the user to confirm.* `Unsafe.Add` and
   `Unsafe.IsAddressLessThan` (admitted 2026-10-31 for element pointers, "answered only where
   the sum is again a pointer the interpreter represents") now also answer for a `localloc`
   pointer and a string-character pointer. The 2026-10-31 text names "a string's characters"
   among what stays refused, *because* `_firstChar` was only a field pointer; with an index
   beside it the argument that admitted arrays applies word for word, but it is a wider
   answer than was decided: `youngest.Name[1]` answers `'o'` under `never`, where
   `funceval_spans.rs` recorded the placeholder's refusal. No new placeholder is answered.

   *Also changed, each needed by the rows above:* a value type's constructor called on a
   local nothing has written (`ldloca; ..; call .ctor`, how C# compiles `Span<int> s =
   stackalloc ..`) finds the type's zero there; `sizeof` and `Memory::scalar` know a primitive
   typed by its class (`System.Char` as a generic argument: "the size of 'char' is not
   known"); arithmetic on a managed pointer is refused (a rule, so the frame is offered for
   escalation) where it was reported as invalid IL.

   *Two wrong answers found on the way, neither the walls' own, both fixed:*
   - **A boxed number the program holds was a number on the stack** (`memory.rs`
     `boxed_number`). `brtrue` took a boxed `0` or `false` read out of an `object[]` or an
     `object` field for null: `Gather.FirstText(pzeros)` (`xs[0]?.ToString()` over the
     program's `{ 0, false, 0.0, null, 'z' }`) answered `"null"`, the program `"0"`. The same
     root made `Gather.Kind(pobjects)` a refusal ("comparing a 32-bit integer with an object
     reference"). The reference is handed over now (never null, compared by identity,
     `isinst`/`unbox.any`/`callvirt` by the type of what it holds); a boxed *struct* is still
     read as a copy.
   - **An override under a closed generic base was not found** (`override_on_type`). `class
     IntShelf : Shelf<int>` overrides `Put(T)` as `Put(int)`: never the same signature bytes.
     The base's body ran -- `Shelves.Put(3)` -1 for 103 -- and through CoreLib, once a span
     over a string could be made, `"abc".LastIndexOf("l")` ran `SearchValues<T>.
     IndexOfAnyExcept`'s base body and reported its `UnreachableException` as thrown. Where
     the bytes differ the parameters are now compared as rendered under each side's type
     arguments, as the interface walk already did.

   *Measured: `compiler_sweep.py`*, all seven sets (a new `stack` set, 46 expressions over
   `corpus/Extensions/Stackalloc.cs`; 48 more rows in `strings` and `params`): **12,137
   expressions, no wrong answer, 85 refusals.** On the 12,043 expressions of the entry above:
   92 refusals before, 74 after. Of its 31 expanded-call rows, 15 answer (`Split` 10, `Trim`
   3, `Join` of one value 2) and 16 are refused at a placeholder: `Unsafe.As<TFrom, TTo>` 11
   (`Join` 7, `Format` 3, `Path.Combine` 1), `Type.get_TypeHandle` 3, `Unsafe.AsRef` 2.
   The `ToString("N2")` family (14): the four that throw `FormatException` answer so; ten
   are refused further in. **Two rows that answered are refused now**: `double.Parse("-7.5",
   InvariantCulture)` and `Convert.ToString(vm)` reach `RuntimeHelpers.
   IsReferenceOrContainsReferences` on a path the replay did not take the round before
   ("the run is not the one the answer belongs to").

   *What is still refused, and why -- the placeholders behind the walls.* Each is `[Intrinsic]`
   IL the JIT replaces, and each needs its own decision (2026-09-24). By name:
   `Unsafe.As<TFrom, TTo>(ref TFrom)` (every `Span<T>.CopyTo`/`string.CopyTo` through
   `Buffer.Memmove`, `Span<char>.ToString()`, `ProbabilisticMap` for more than three
   separators -- so everything that builds text in a buffer: `Join`, `Format`,
   `Path.Combine`, an interpolated string); `Unsafe.AsRef<T>(ref readonly T)` (`new
   ReadOnlySpan<char>(in separator)`: `Join(char, ..)`); `Type.get_TypeHandle`;
   `RuntimeHelpers.IsReferenceOrContainsReferences<T>()` (the `Span<T>(void*, int)`
   constructor: `Split` answers under `always`, where the placeholder is run in the program,
   and not under `never`); `Lzcnt.get_IsSupported` and its family (`BitOperations.Log2`,
   under every integer's formatting; the same shape as the admitted
   `IsHardwareAccelerated`).

   *The cost, measured in the suite.* Interpreting further changes **which call an
   `onRequest` row offers**: where a `ToString` stopped at one of these walls and the whole
   `ToString` was the nearest call to make, it now stops later and offers the innermost call
   instead -- `Lzcnt.get_IsSupported`, `IsReferenceOrContainsReferences`, the type
   initializer of `ArrayPool<char>`. True, and smaller, but a worse sentence to read, and
   under `always` more calls are made for the same answer. 30 rows in 11 scenarios re-opened
   and were judged in four classes (the offer's name, 21 `expected`; the members of a row
   that became an offer, `graphs`' `TargetSite`, 4 `expected`; a lambda row that went from a
   refusal to an offer, 1 `gap`; `StackTrace` under `always`, 4 `gap`).

   *Tests:* `cil/tests/interpret.rs` (six, by hand-assembled IL) and `header.rs` (one);
   `engine/tests/stackalloc_calls.rs` (five) over `corpus/Extensions/Stackalloc.cs` and
   `Overrides.cs`; `params_calls.rs` `a_box_the_program_holds_is_never_null`. Six tests that
   recorded the old walls were moved to what is true now (`funceval_spans`, `linq`,
   `params_calls`, and the offers in `funceval_rendering`, `funceval_writes`,
   `funceval_copies`). `cargo test --release` 646 of 646. vscode-smoke not run: nothing
   under `crates/hexdbg` changed.

   **Taken 2026-12-10 (linux-x64): outermost escalation** -- variant B of
   `wip/outermost-escalation-2026-11-02`, the user's decision; the rule "as built" above
   ("innermost first ... the nearest enclosing one it can make") is no longer the rule.
   `Memory::escalate` is still offered each interpreted frame innermost first, but an eligible
   frame is now **held**, not taken (`DebuggeeMemory.held`, its `Call` built as before, with
   its mark), a further-out eligible frame replaces it, and the frame taken is the
   **outermost eligible one** -- for every escalation, not only a writing one
   (`prefers_outermost` answers true). Eligibility, the catch rule, the one-call-a-round rule,
   the modes and `funcEvalCallBudget` are unchanged; so are the replay and the memo. *Why B and
   not A (writing frames only):* an inner call made in one round and then enclosed by a frame
   made whole in a later round is wrong for any wall, not only a store -- the leak below went
   through a lock.

   *What it changes for a user.* An aggregate over a sequence that advances as it is read
   answers as one real call (`countdown.Last()` 1, `Max()` 3, `Sum()` 6, where each was refused
   on a stale read), and the program is left as one real call leaves it: one enumeration per
   aggregate (`rounds`: `Enumerations` 1, 2, 3 where it was 2, 4, 6), and a spent ticker throws
   on the second evaluation, as in every debugger that makes calls. An `onRequest` offer names
   the outermost eligible call -- the getter the row is for (`Exception.get_TargetSite`,
   `Delegate.get_Method`, `RuntimeMethodInfo.get_ReturnType`) where it named the call nearest
   the wall (`GetExceptionMethodFromStackTrace`, `FindMethodHandle`) -- and that is the call
   the expansion makes. **The price is the principle**: "interpret as much as possible, make
   the least call" is given up for a frame that meets a wall; a user method that does visible
   work and takes a lock somewhere inside now runs whole in the program.

   *Measured, with the patch in* (.NET 10.0.13). `cargo test --release --no-fail-fast` **647
   passed, 0 failed, 1 ignored** (646 + the patch's
   `a_writing_frame_makes_the_outermost_eligible_frame_whole`; the three tests the prototype
   moved, and one more it did not: `a_struct_a_call_made_in_the_program_returns_is_answered`
   asserted `tally.Enumerations` 4, "two an evaluation" -- it is 2, one an evaluation).
   vscode-smoke **244 of 244** after one check was moved to the new offer
   (`needs a call to 'FuncEval.Escalation.Outer'`, was `Locked`). The whole difftest suite: **328
   rows re-opened in six scenarios**, no wrong answer among them, in two classes. 323 `onRequest`
   offers renamed (`nc-exceptionbreakpoint` 159, `nc-nojmcexceptionbreakpoint` 118, `graphs`
   34, `nc-evaluate` 10, `nc-variables` 1, `nodeviews` 1; `expected` -- a refusal changing its
   sentence; the prototype's seven scenarios had shown 44 of these, the two exception-breakpoint
   chains were not among them); and 5 `always` rows in `graphs` newly answered `{Void}` /
   `{System.Void}` within the call budget (the recorded rendering class, `gap` on netcoredbg).
   Live, 46 of 46 green. `bench_web.py`, 9 reps, `repl`, median ms, before -> after:
   `_appHost.HttpPort` 9.3 -> **3.9**, `Request.Headers.First().Key` 15.5 -> **8.1**,
   `Environment.MachineName` 8.4 -> 5.0, `_appHost.FriendlyName` 8.0 -> 6.5, the rest within
   noise (`Headers.Count` 12.6 -> 12.3, `Headers.Any()` 13.9 -> 12.1). **The reference-count
   leak is gone**: `_appHost._config._providerManager._refCountedProviders._refCount` reads 1
   before and 1 after three `HttpPort` evaluations (it read 1 -> 4), each of which is now the
   one call `AppHost.get_HttpPort`.

   *Not covered, and seen.* A **leaf** call (a placeholder or a no-IL method, made at the leaf
   without escalation) made in one round and enclosed by a frame escalated in a later round is
   still made twice: `Environment.MachineName` is `Interop.Sys.SetErrNo` and then
   `Environment.get_MachineName` whole (`HEXDBG_TRACE`), which is why it is 5.0 ms and not the
   3.2 the prototype measured before the pointer walls made `SetErrNo` reachable. Harmless
   there (it sets `errno` to 0); a leaf with an effect would leak as `GetReference` did.
   The refused `Where(..).Count()` still costs the program an enumeration (the lambda keeps
   every frame out to `Count` ineligible). And the listing case in the prototype's README
   (sibling rows' calls dropped below a frame's mark) is untouched. Windows and the Mac have
   not run with it.

   **Built 2026-10-24 (linux-x64), taken by the user 2026-10-31 and ported: a span over the
   program's array -- two more JIT placeholders answered by the interpreter** (`cil`
   `JitIntrinsic::ArrayDataReference`/`AddElements`, `interp.rs` `past_the_end`;
   `eval/memory.rs` `jit_intrinsic`). Held in `wip/spans-2026-10-24/` until the user's decision
   (next to the 2026-09-24 one, section 8 question 8); the patch was made on `361f734` and no
   longer applied, so it was re-expressed on the tree of 2026-10-31: the two intrinsics sit next
   to `BuiltType` (the user's 2026-10-25 `GetType()` decision, built 2026-10-26), and
   `jit_intrinsic` matches owner, name, generic arity and argument count in one table after
   the `Object.GetType()` check. The wall it removes: `nums.Any`/`All`/`Count`/`First` with a
   lambda on a `List<int>`, and `toSort.Sort` with one, got past `GetType() == typeof(...)` and
   stopped at `MemoryMarshal.GetArrayDataReference`, a placeholder returning a managed pointer,
   which no func-eval hands back; every enclosing frame takes the lambda, so escalation had
   nothing to make. Since `BuiltType`, a *built* source (`new int[] { 4, 6 }.Sum()`, `Count()`
   over a `Where`) stopped there too.

   *What.* **`GetArrayDataReference<T>(T[])`** is, by the JIT's own expansion
   (`importercalls.cpp`, 10.0.13: a null check, then `gtNewArrayIndexAddr(array, 0)` with the
   range check cleared), `ldelema` at 0 -- a `ManagedPtr::Element` (or `BuiltElement`), which the
   interpreter already makes; a null array throws the program's `NullReferenceException`.
   **`Unsafe.Add<T>(ref T, int | nint | nuint)`** is `source + offset * sizeof(T)`
   (`NI_SRCS_UNSAFE_Add`), answered only where the sum is again a pointer the interpreter
   represents: an element pointer moved by whole elements (a `ref T` into a `T[]`, or by
   covariance into an array of `T`-sized elements, so the element size is `sizeof(T)` and the
   sum is an index), and any pointer moved by zero, which is itself. Refused, with the
   placeholder's sentence as before: a non-zero offset on anything but an element pointer (a
   string's `_firstChar`, a local, a field), an index below 0, `Add<T>(void*, int)` (it arrives
   as a native int), and the non-generic `GetArrayDataReference(Array)` (it has a body). **Past
   the end**: an empty array's "where element 0 would have been" (CoreLib's own contract: never
   dereferenced), or `Add` beyond the last element, makes a pointer that compares and moves like
   any; a read or write through it is undefined in the program and is refused (`past_the_end`),
   never reported as an `IndexOutOfRangeException` the program would not have thrown -- the
   interpreter's built-array read through such a pointer used to say exactly that.

   *Measured on 2026-10-31* (every value checked against the .NET 10.0.13 runtime with a scratch
   program over the corpus values). Under `always`, and under `onRequest` in the REPL (where the
   request makes the program object's `GetType()`; a watch offers it, the mode's contract):
   `nums.Any(n => n > 8)` true, `All(n => n > 0)` true, `Count(n => n > 3)` 3, `First(n => n >
   4)` 5 -- the program's own locals and sharpdbg's values; `words.Any(w => w.Length > 6)` true,
   `people.Any(p => p.Age > 40)` true; over the appended `Spans` class, `Spans.Empty.Any(n => n
   > 0)` false, `.All(..)` true, `Spans.NoInts.Count(..)` 0 (made, never read),
   `Spans.Some.Count(n => n > 5)` 2, `.First(..)` 8, `.Sum()` 27, `.Max()` 15. Over a *built*
   source, with nothing made in the program: `new int[] { 4, 6 }.Sum()` 10, `.Max()` 6,
   `nums.Where(n => n > 3).Count()` 3. `toSort.Sort((a, b) =>
   ...)` reaches the comparison (`ArraySortHelper<T>.Sort`'s `try`), the lambda divides by zero,
   and the catch rule refuses it (the program wraps it in `InvalidOperationException`,
   sharpdbg's and the runtime's answer); the list is untouched. **Under `never` and `onRequest`
   (watch) one row moved**: `String.get_Chars` is `Unsafe.Add(ref _firstChar, index)`, so
   `people.FindIndex(p => p.Initial == 'C')` (`Name[0]`) answers 2 with no call, where it was
   offered as a call to `get_Chars`; `youngest.Name[1]` is still the placeholder under `never`
   (a call under the other two). The next walls, by name: `ToList()`/`ToArray()` over a `Where`
   at `Unsafe.As` (reinterpretation, refused by the 2026-09-24 line); `OrderBy(..)` then an
   aggregate at `Unsafe.IsAddressLessThan` (question (d), the LINQ intermediates entry; it
   answers since 2026-10-31's second round); under
   `never`, `new int[] { 4, 6 }.Sum()` at `Vector.get_IsHardwareAccelerated`.

   *Found, not fixed (recorded by the 2026-10-24 agent, not re-measured).* With these two
   switched off, `words.Count(w => w.Length < 3)` answered while `people.Any(...)` stopped at
   `GetArrayDataReference`: for a `string` element type `TryGetSpan`'s `GetType() ==
   typeof(TSource[])` and `== typeof(List<TSource>)` both came out **false**, and LINQ took its
   enumerator path -- a wrong intermediate the final answers do not show (both paths compute
   the same value). From the code only: `type_identity` keys `System.String` as `ee` when
   ICorDebug gives `ELEMENT_TYPE_STRING` and as `t<module>:<typedef>` when it gives a `CLASS`,
   so the same type can compare unequal depending on where it came from. No expression the
   binder accepts shows it directly; left with a recorded symptom and no test.

   *Measured, difftest* (live, linux-x64, 2026-10-31): `linq` gains 9 rows, appended
   (`Spans.Empty.Any`/`All`, `Spans.NoInts.Count`, `Spans.Some.Count`/`First`, `new int[] { 4, 6
   }.Sum()`, and three `OrderBy` rows for question (d)); classes, all fingerprinted
   (difftest/README.md, "A span over the program's array"): netcoredbg's lambda parse against
   sharpdbg and against the always arm's answers, `gap` on netcoredbg; its `OmittedArraySize`
   for `new int[] { .. }`, `gap` on netcoredbg; the onRequest arm's new rows offered,
   `expected` (the mode's contract); `people.FindIndex(p => p.Initial == 'C')` answered under
   onRequest, `gap` on netcoredbg; `toSort.Sort` at the catch rule, `gap` on hexdbg. Confirmed
   green live; `collections`, `views`, `comparer`, `gates`, `usings`, `generics`, `basics`,
   `members`, `enumerators`, `nc-evalarraysindexers`, `nc-extensionmethods`, `nc-evaluate`,
   `nc-generic` live: green, nothing moved. (`ToList()` over a `Where` stops in
   `<PrivateImplementationDetails>.InlineArrayAsSpan`, the inline-array scratch buffer's
   `Unsafe.As<TBuffer, TElement>`.)

   *Tests.* `cil` +4 (element 0 and `Add` by an `int` and a backwards `nint`, the same pointer
   `ldelema` makes; null throws; past the end refused on an empty array and after `Add`; `Add`
   on a local by one and before element 0 is the placeholder's refusal, by zero the local),
   `tests/funceval_spans.rs` (new, 4: the four rows and `Spans.Some`, `words`, `people`; empty
   storage made and never read; the sort at the catch rule; a string's first character under
   `never`), `linq.rs` (the `Initial` row answers, `Name[1]` refused), `built_chains.rs` (two
   walls moved: `nums.Where(..).Count()` answers, `new int[] { 4, 6 }.Sum()`/`.Max()` answer,
   `ToList()` over a `Where` named at `Unsafe.As`). Each fails with its half switched off
   (checked: `Add` off -- three of `funceval_spans`' four; `GetArrayDataReference` off -- three
   of the four, a different three).

   **Built 2026-10-24 (linux-x64): a struct copy's properties, its `ToString`, and a copy
   passed on** (`values::Held`/`HeldField`/`HeldValue`, `StructCopy::ty`/`held`,
   `copy_text`/`copy_properties`/`copy_statics`/`static_named`; `eval/memory.rs`
   `hold`/`import`; `getter.rs` `This`, `interpret_on`, `copy_member`, `copy_receiver`,
   `read_row`; `binder.rs` `CallThis`, `Receiver::Copy`, `copy_arg`, `type_names_of`;
   `render.rs` `copy_to_string_text`; `session.rs` `render_read`, `copy_static`; `cil`
   `invoke_with`'s outward receiver). The "not done" of the entry above, all three parts,
   under the user's decision as it stands: a copy is read-only and never made in the
   program to be shown.

   *The design question, decided by what the copy is.* A copy kept only rendered fields; a
   getter, a `ToString` or a call needs the struct as a `cil::Value::Struct`. Of the options
   -- property rows computed eagerly when the copy is built, or the path re-run and the
   getter run in the same `DebuggeeMemory` -- neither was taken, because a third is what the
   rest of the engine already does: the copy now carries the struct itself (`Held`), its
   interpreter ids replaced by what they stand for (the `ICorDebugType`, each field's class
   and token, the live object values, numbers as stacked, strings built, nested structs), and
   any interpretation at the stop takes it back (`DebuggeeMemory::import`: `intern_field`
   keys an instance field by its token, `intern` an object by its address, so a `ldfld` in
   the getter finds the field under the id it resolves). The copy is still rebuilt by
   re-reading its path on every read, so `Held` never outlives a `Continue`: a replay round
   re-reads the path and re-imports, as every value is re-read. Eager rows were rejected on
   evidence of the step-4 machinery: a getter's call must be recorded in the round of the
   *row* that needs it -- inside the copy's build, an `onRequest` offer would have made the
   copy itself the lazy row.

   *What is built.* (1) **Properties**: a copy expands to its fields, then the instance
   properties its type declares that no field stands for (`listed_on`, as a live struct's),
   each read by `property_row` -- the live rows' function, with `This::Copy` -- so a getter
   that needs a call is recorded for the replay under `always` and offered by name under
   `onRequest`, never under `never`; then its type's `Static members` where it has statics,
   as a live struct's expansion offers them. A member read through a copy (`x.Key`, a row
   re-read) is its field, else its property interpreted against it, else a static field of its
   type. (2) **A receiver, an argument**: a call, an indexer or `ToString()` on a copy binds on
   its type and runs with the copy as `this` -- the `&` a value type's own method takes,
   pinned (`Interpreter::pin`, kept for exactly this and unused until now), or the value for a
   method a reference type declares, which the `callvirt` boxes in the interpreter's heap; a
   copy as an argument is typed as its struct (assignable to its type and interfaces, not
   `object`, as for a struct the program holds) and passed as the `Value::Struct` it was.
   **Escalation reaches the copy**: where the outermost frame of such an interpretation is
   made in the program (no IL, or step 3), its receiver is the copy as it was on entry, which
   step 5 boxes in the program (`invoke_with`'s outward receiver; a frame inside it is never
   handed the copy, since what it did to the copy would be lost to the frames reading it
   after). The box is an argument of a made call, as step 5 boxes a copy argument today; the
   copy is never shown as a box. (3) **`ToString` as the presentation**: where the copy's type
   has no `[DebuggerDisplay]`, its `ToString` override interpreted against the copy, rendered
   inside the request's round (`render_read`; an evaluate's and a lazy expansion's copy used
   to be rendered after the replay had closed), offered by name under `onRequest` where it
   needs a call, nothing run under `never`. Logpoint holes render a copy the same way.
   **As an operand** a copy is what a struct the program holds is: the fold binds no
   user-defined operator for either, so both are refused with one sentence (tested) -- the
   remaining gap is operators, not copies.

   *Found and fixed on the way*: a row an expansion listed through a **generic base** could
   not be read again -- `SortedSet<T>.Min` under a `TreeSet<T>` answered "does not contain a
   field named 'Min'" when expanded, because `read_instance`'s walk stops at a TypeSpec base.
   Rows are now re-read as they were listed (`getter::read_row`: that walk first, then the
   type hierarchy with each level's arguments). The expression path is unchanged (a watch of
   `sorted._set.Min` still refuses; recorded in the fragments entry as not done).

   *Measured.* `views` (`onRequest`): the four `SortedSet<KeyValuePair<string,int>>.Min`
   rows are offered by name for `KeyValuePair.ToString` (the recorded class "a struct's
   presentation that needs a call, offered", `expected`); the offer makes it with the copy
   boxed, `{[a, 1]}`, and expands to `key`, `value`, `Key`, `Value` -- netcoredbg's four.
   `graphs`: the `MethodHandle` (`RuntimeMethodHandle`, 2 rows) and
   `System.IRuntimeMethodInfo.Value` (`RuntimeMethodHandleInternal`: `m_handle`, `Value`,
   `Static members`, 3) copies now **agree with netcoredbg's counts** in both hexdbg arms --
   the recorded "expands to its FIELDS, not its properties" `gap` entries no longer match (left
   for the prune). The note there guessed netcoredbg's third row was `IsNullHandle`; that is a
   method, and from the source the third is the `Static members` node for the static property
   `EmptyHandle` (netcoredbg's own row not seen: its adapter exits expanding that deep).
   `collections`, `generics`, `shapes`, `nc-variables`, `nc-evalarraysindexers`: green, nothing
   moved. In the corpus (`FuncEval`'s `Copies`, appended): `Copies.Prices["tea"]` is
   `{3 EUR}`, expanding to `Amount 3`, `Currency "EUR"`, `Doubled 6`, `Locked 103` (a lock:
   made with the copy boxed); `.Plus(2)` `{5 EUR}`, `[4]` 12, `.ToString()` `"3 EUR"`,
   `.GetHashCode()` made as `ValueType.GetHashCode` on a box, `Copies.Total(tea, cake)` 8;
   `Copies.Purse.Cash` under `onRequest` `{7 EUR}` with `Locked` offered, under `never`
   `{FuncEval.Money}`.

   *Tests.* `cargo test` 370 -> **375**, warning-free: `tests/funceval_copies.rs` +5 (a
   copy's properties against the copy and CS1612 on a property row; a receiver, an indexer,
   `ToString`, `GetHashCode`, an argument, an operand; the rows by mode; `views`' `Min`
   through a generic base, offered, made, expanded; `graphs`' statics), each failing with the
   change switched off. *Not done*: a `[DebuggerDisplay]` fragment naming a copy's property or
   method (the display still renders from fields only, else `{Ns.Type}`); a property declared
   by a generic base read by name in an expression; user-defined operators (for any struct).

   **Built 2026-10-24 (linux-x64): user-defined operators** (`eval/binder.rs`, the
   "User-defined operators" section: `overloadable`, `operand_type`, `user_operator`,
   `run_operator`, `predefined`; `declared_on` split out of `candidates_on_type`, the
   result-reading tail of `run_call` out as `returned`; `eval/mod.rs` `evaluate_in`'s
   not-primitive arm; `eval/conversion.rs` `Operator` carries its method;
   `eval/primitive.rs` `narrows`).

   *Chosen by count.* `difftest/tools/survey_evaluator_gaps.py` and a per-sentence ranking of
   every refusal in `captures-run4` (the engine as of 2026-10-24, both hexdbg arms; the
   `--walls` table's `offered call` rows are offers by the mode rules, not refusals). Rows
   where at least one oracle answers, per arm (onRequest / always): the Phase 1 catch-all
   sentence **76 / 76**, of which **45 are a user-defined operator** (`testClass + 1`,
   `!testStruct`, ...), 23 a null-conditional (`child?.i_child`, `array1?[0]`), 7 `??` over
   class operands, 1 `null + null` typed `string`; then `the call threw
   IndexOutOfRangeException` 6 / 10 (the throw-presentation class), `KeyNotFoundException`
   0 / 10, `NullReferenceException` 6 / 4, a built result not shown 5 / 5, the
   `GetArrayDataReference` placeholder 0 / 4 (held for the user), and nothing else above 4.
   No recorded decision touches an operator: it is user code, interpreted, so no
   placeholder, no call made in the program, and the same answer in every mode. M1b's "what
   it deliberately will not answer" (§5) named it M3's; this is that.

   *What.* An operator expression the fold hands back (an operand is not a primitive) over a
   value of a class or struct of the program's own binds as C# §12.4.4-§12.4.6 says: each
   operand type's own `op_X` (static, `specialname`) that apply, else its nearest base's;
   applicability counts a user-defined implicit conversion of an operand (§10.5.4, chosen by
   `eval::conversion` as a set's is); among several, an operand that matches its parameter
   exactly decides it, else the better conversion target, else CS0034. None applies: the
   predefined operator over what each program-type operand converts to, through the one
   `implicit operator` to a C# primitive it declares (`testStruct2 - 1` is `(int)testStruct2 -
   1` = 776), and with no such conversion C#'s CS0019/CS0023, operand types as written. The
   operator and each conversion run in one interpretation, so a `TestOperators1` the
   conversion builds is the interpreter's own and never escapes. An operator over a program
   type is also an argument (`Math.Max(testClass + 1, 7)`). Handed back, the sentence
   unchanged, wherever a rule is not modelled: `null` or a string operand, an enum, a
   delegate, `Nullable<T>` (lifting), `==`/`!=` with no user operator over a reference
   (reference equality), a type converting to `string`, a nullable or more than one primitive.

   *Found on the way, fixed: a binder bug.* `narrows` called two types of one width
   equal, so `uint` -> `int`, `ulong` -> `long`, `ushort` -> `short`, `byte` -> `sbyte` and
   `char` -> `short` were implicit to overload resolution, and `1u + testClass` bound
   `operator +(int, T)` and answered 66 where C# says CS0019. A method call with such an
   argument could pick a wrong overload the same way; no recorded row did (the scenarios that
   call methods ran green, below). `char` -> `ushort` and some widenings below `int`
   (`byte` -> `short`) are still answered *no* (`convert_to` has no such arms): a refusal at
   worst, not touched.

   *Checked against the compiler.* The 55 operator expressions `nc-evaluate` asks at
   `BREAK2` were compiled and run on a copy of the three types with the .NET 10 SDK: it
   rejects exactly 10 (CS0019) and prints the other 45's values; hexdbg answers those 45 with
   the compiler's values and types and refuses the 10 with its CS0019 text, in every mode.
   netcoredbg agrees on 42 and refuses `testStruct2 ^`/`&`/`|` (a predefined operator through
   a user-defined conversion); sharpdbg agrees on all 45.

   *Measured, difftest* (`nc-evaluate` live, both hexdbg arms): **159 divergences per arm
   closed** (732 -> 573, 628 -> 469), and two classes triaged per arm: the ten CS0019s, word
   for word netcoredbg's without its `error CS0019: ` prefix (`expected`, the M1b note's
   reasoning), and the three `TestOperators3` rows (`gap` on netcoredbg). The `gap` entries
   the closed rows carried are stale (526 stale of 2113, from 164 of 2069), left for the prune.

   *Tests.* `cargo test` 370 -> **373**, warning-free: `tests/operators.rs` +2 (the 55
   expressions in all three modes against the compiler's table; comparisons the class
   declares, parentheses, an operator as an operand and as an argument, an unreadable operand
   reported as itself, `== null` handed back), `primitive` +1 (one width, unsigned to signed).
   Each fails with its change switched off.

   *Not done.* An operator over a program type *inside* a primitive expression
   (`(testClass + 1) * 2`): the fold recurses into its own operands and does not ask the
   binder, so it is refused as before. `&&`/`||` through `operator true`/`false`; `++`/`--`;
   lifted operators over `T?`; an operator a generic type declares through
   `eval::conversion` (its conversions are not looked at, as for a set); an interface's
   static operators. The null-conditional (23 rows) and `??` over objects (7) are the next
   two by the same count.

   **Built 2026-10-24 (linux-x64): null-conditional access, `??` over a class, and an
   operator over a program type inside a primitive expression** (`eval/binder.rs`: the
   "Null-conditional access" section -- `lifted`, `null_receiver`, `short_circuited`,
   `static_step`, `return_type` -- and the "`??` over a class" section -- `coalesce`,
   `coalesce_rule`, `static_side`; `Carried::Typed`, `Root::Group`; `eval/primitive.rs`
   `Operand::null_of`; `eval/mod.rs` `read_operand`, `folded`).

   *Chosen by count.* The remaining Phase 1 catch-all rows in `captures-run4` where an oracle
   answers (the operators entry above): 23 null-conditional (`child?.i_child`,
   `array1?[0]`, `sinull?[0]`), 7 `??` over class operands, 1 `testString1 + testString1`.
   Plus `(testClass + 1) * 2`, which that entry left.

   *What, as C# says it.* **`?.` and `?[`** (§12.8.8, §12.8.13) are links of the binder's
   chain walk, which now takes a chain with no call in it when it has one. On a null receiver
   **the whole rest of the chain short-circuits**: nothing after it is read, called, indexed
   or has its arguments evaluated, and the answer is a null *of the type the rest of the chain
   has*, worked out from the receiver's static type (a live null carries the type it was
   declared as) through the members' declarations -- a field's type, a property getter's,
   method's or indexer's return type (overloads of one arity must agree on it, else refused
   by name), a generic method's under the type arguments written. When it does not
   short-circuit, a value-type answer is **lifted to `T?`**: `child?.i_child` is `402` typed
   `int?`, rendered as a `Nullable<int>` the program holds renders; a reference, a string, or
   a `Nullable<T>` already is its type. Parentheses end the short-circuit: `(a?.b).c` on a
   null `a` is the null dereference C# makes it. The compiler's rejections are refused with
   its sentences: an `int?` index into an array (CS0266, `array1?[conditional_access?.member
   .index]`), a member the type does not declare even when the receiver is null (CS1061,
   `methodCallTest2Null?.member.Calc2()`), a static method through an instance (CS0176).
   **`a ?? b` with a class operand** (§12.12): `a` is evaluated, **`b` only when `a` is
   null**; when it is not, `b`'s type is read from declarations as a short-circuited chain's
   is (a literal, a local or a field of `this`, then members, indexes and calls; another
   `??`), and an operand typed no other way is refused by name rather than evaluated. With
   `A` the type of `a`: a non-nullable value type is CS0019; else the result type is `A` if
   `b` converts to it, else `B` if `a` converts to that, else CS0019 -- reference conversions
   only. A null answer is a null of the result type (`test_null ?? test_null` is a null
   `coalesce_test_A`). **A `string` local that holds null is a `string` to the operators**
   (`Operand::null_of`): `testString1 + testString1` is concatenation, `""`, where `null +
   null` stays refused. **An operator over a program type inside a primitive expression**
   (`(testClass + 1) * 2` = 110): the binder already made each operand once through
   `argument` (the nested operator is one); when every operand is then a C# primitive the
   predefined operator applies to them, so nothing runs twice. Nothing in any of this runs in
   the program beyond what each operand already needs, so every `funcEval` mode answers the
   same.

   *Checked against the compiler, not an oracle.* Every `?.`, `?[` and `??` expression the
   scenarios ask (86, harvested from `scenarios/ported/*.json`), `testString1 + testString1`,
   and 54 more of the same shapes (nested operators, struct and enum members through `?.`,
   `??` with `object`, a base class, a cast, a nested `??`) were compiled and run on a copy
   of the corpus types with the .NET 10 SDK (`Show<T>(() => expr)` printing `typeof(T)` and
   the value; a rejected line's error read off the build). hexdbg's answers in the live dumps
   of `nc-evaluate`, `nc-evalarraysindexers` and `nc-generic` agree with that table on all 88
   rows asked there, value, type and refusal. netcoredbg agrees on 61 of 87: it never lifts
   to `T?`, types a short-circuited null as the *receiver*, answers `20` for the CS0266
   expression and `null` for the CS1061 one. sharpdbg agrees on 81: it types a null of a
   class `object` (4 rows) and refuses `"first".ToString()??"second".ToString()`.

   *Measured, difftest* (`nc-evaluate`, `nc-evalarraysindexers`, `nc-generic` live, both
   hexdbg arms): `nc-evaluate` **88 divergences per arm closed** (573 -> 485 onRequest,
   469 -> 381 always); the rest is triaged in seven classes (difftest/README.md
   "Null-conditional access and ?? over a class"), every one a `gap` on netcoredbg except the
   26 CS0019 rows, which carry the `??` rows' recorded verdict. The Phase 1 catch-all now
   answers no row an oracle answers (11 rows remain, all refused by both oracles too:
   `array1[]`, `sizeof(a)`, `+enumUnary`). `linq`, `display`, `usings`, `nc-variables` and
   `nc-extensionmethods` ran live: nothing new.

   *Tests.* `cargo test` -> **408** (from ~397 on this base), warning-free:
   `tests/null_conditional.rs` +5 (every row above against the compiler in all three modes;
   `??` not evaluating its right side; a null string operand; nested operators; a
   short-circuit typed through an indexer and a generic method), `binder` +1 (the chain
   shape and the parenthesis), `primitive` +1 (a null `string` operand). Each fails with its
   change switched off (checked in two rounds: `?.`, null string and nested operators off;
   `??` off).

   *Not done.* The lifted rules: an operator or a `??` over a `T?` operand (`child?.i_child
   + 1`, `child?.i_child ?? 0`) and `Nullable<T>`'s own members (`(x?.i).HasValue`) are
   handed back or refused by name, never answered unlifted. A struct or enum the program
   holds, reached through `?.`, stays the live value typed as itself, not `S?` (lifting it
   would cost its expansion). `??` through a boxing or a user-defined conversion is handed
   back. The right operand of `??` **in the primitive fold** (`A_string.ToString() ?? x`,
   strings only) is still evaluated whatever the left holds -- the fold types by
   evaluating, as before this entry. A short-circuited call on an extension method, or over
   overloads that differ in return type at one arity, is refused by name. `&&`/`||` through
   `operator true`/`false` (`!testClass && true`) remains the operators entry's.


   **Fixed 2026-10-24 (linux-x64): a doubted null dereferenced is an offer, not a throw.**
   Found probing everyday watches on a scratch program: `small[1]` on a
   `Dictionary<int, string>` answered "the call threw System.NullReferenceException" under
   `onRequest` -- a false sentence about the program -- where `always` answered `"one"`.
   `EqualityComparer<int>.Default` is a JIT intrinsic: the program's JIT-compiled code had
   loaded `EqualityComparer<int>` without ever reading the static, so the type initializer had
   not run and `<Default>k__BackingField` read null (a `Default` doubt, question 3's), and the
   interpreted `FindValue` dereferenced it. The refusal kept its words because the offer rule
   (`Controller::evaluate_at`) offered a failed evaluation only for a `Missing` read or a refusal
   the doubted read *grew*, so that an unrelated doubt (a globalization switch read `false`)
   would not turn a placeholder refusal into an offer. That rule stands; one case joins it:
   **an interpreted `NullReferenceException` with a doubted static that read as a null
   reference** (`Pending::null`, `funceval::threw_null_reference`) is offered as one
   initializer away, and expanding the offer runs it and answers. `comparer`'s corpus is the
   other half (the type not loaded at all, `Missing`, already offered). Engine test
   `tests/preloaded.rs` on a new corpus `Preloaded` (the scratch program as it was, not
   minimised: a `Dictionary` built with an initializer did not reproduce it alone), failing with
   the rule off. This is plausibly the ranking's "bare `NullReferenceException`" row (6 / 4);
   the live scenarios say which rows moved.

   **Built 2026-10-24 (linux-x64): a chain through what it built -- question 8's stage 1 as it
   was written** (`eval/binder.rs`: `Carried::Built`, `Kept`, `continue_chain_kept`,
   `built_member`, `built_index`, `carry_value`, `extension_receiver_arg`, `lambda_parameters`,
   `lambda_result_type`, `declared_chain_type`, `declared_member_type`; `run_call`'s `kept`;
   `cil::Interpreter::next_call`; `eval/memory.rs` `next_call`, `live_type`, `implements`'s
   argument-carrying walk, `invoke_delegate`'s object answer; `eval/mod.rs`
   `lambda_body_object`, `built_sentence`).

   *The defect.* Question 8 admits "the iterator `Where` returns to `Count`" as stage 1, and
   the binder refused exactly that: it walks a chain link by link with a fresh interpreter per
   call, so the iterator the inner link returned was that link's final result, refused "its
   result is a new 'ListWhereIterator<Linq.Person>' that this evaluation built" -- under both
   `onRequest` and `always`, for `people.Where(p => p.Age > 30).Count()`, `nums.OrderBy(n =>
   n).First()` and every chain like them. *What.* A call whose result is an object the
   interpretation built hands back `Carried::Built` and **its interpretation** (`Kept`: the
   `DebuggeeMemory` and the `Interpreter`, heap and all) to the chain walk, which passes both to
   the next link: a call on it (its receiver, or an extension method's first argument), a
   property (its getter, with the object as `this`), an indexer, an array's `Length` and
   element. `Interpreter::next_call` and `DebuggeeMemory::next_call` forget what one call's run
   learnt (a refused store, a catching frame, a settled escalation, the instruction count and
   clock) and keep the heap, its budget and every id the heap's objects carry, so each link is
   budgeted and escalated as a fresh call would be. The interpretation lives exactly as long as
   an object of its own is in hand; **a chain that ends at one is refused by its type, with the
   sentence it always had** (stage 2 is not decided): `nums.Where(n => n > 3)` and
   `list.FindAll(v => v > 998)` refuse word for word as before. A field of a built object is not
   read (it would show state only this evaluation wrote). Nothing new is made in the program.

   *Found on the way, each a wrong answer or a refusal the chain exposed, each fixed:* (1) **a
   bare call's links were dropped**: `walk_chain` returned `Calc1()`'s result as the whole
   chain's, so `Calc1().ToString()` answered the int 15 (no scenario asks one); it now walks
   on. (2) **An instance method of the name hid every extension method**, where C# tries
   extensions when no instance method *applies* (§12.8.10.3): `OrderedIterator<T>` declares a
   private `Last(T[])`, and `nums.OrderBy(n => n).Last()` answered "No overload for method
   'Last' takes 0 arguments"; it is `Enumerable.Last`, 9. Where no extension applies either the
   type's own refusal is reported, as C# reports it. (3) **The interface walk gave up at every
   generic base interface**: `x is ICollection<T>` -- `Enumerable.Count`'s first question --
   refused "needs more of the interface table" for any generic class not implementing it,
   because a base interface's arguments were not carried; a row rendered under a closed
   instantiation now carries them (`IEnumerable<int>` walks under `int`), so the `false` is
   proven (`words.Where(w => w.Length > 2).Count()` is 2). (4) **Output type inference typed a
   lambda only over C# primitives** (§12.6.3.7): `people.Select(p => p.Age)` was CS0411 and
   `people.Max(p => p.Age)` ambiguous between all ten `Max` overloads; a parameter of a declared
   type now types its body's member chain from declarations (a field's type, a getter's return
   type, `Length`), and an operator over such members by the promotion rules (`p.Age * 2`),
   never by running it. (5) **A lambda that comes to an object** (`p => p.Home`, `p => p`)
   was refused "a lambda's body is evaluated only when it comes to a C# primitive"; a chain of
   members from a parameter that ends at a reference the program holds now answers that object
   (`people.Select(p => p.Home).First().City` is "Oslo").

   *Checked against the compiler.* Every expression below, and the rows measured failing that
   evening, were compiled and run on a copy of the `Linq` and `Collections` corpus types with the .NET 10 SDK.
   Answered, under `onRequest` (REPL) and `always`: `nums.OrderBy(n => n).First()` 1,
   `people.OrderBy(p => p.Age).First().Name` "Bo", `OrderByDescending(...).First().Name`
   "Cyd", `people.Select(p => p.Name).First()` "Ann", `.Select(p => p.Home).First().City`
   "Oslo", `.Select(p => p).Last().Name` "Cyd", `people.Where(p => p.Age > 30).Select(p =>
   p.Name).First()` "Ann", `nums.Select(n => n * 2).First()`/`.Count()`/`.ElementAt(1)` 10/5/6,
   `nums.OrderBy(n => n).Last()` 9, `nums.Take(2).First()` 5, `nums.Skip(1).First()` 3,
   `nums.Skip(1).Take(2).Last()` 9, `words.Where(w => w.Length > 2).Count()`/`.First()`
   2/"delta"; in every mode `people.Max(p => p.Age)` 41, `list.FindAll(v => v > 995).Count` 4,
   `[1]` 997, `.Capacity` 4, `.FindAll(v => v > 997).Count` 2. Under `never` a LINQ iterator's
   constructor still stops at `Environment.CurrentManagedThreadId` (this thread has no `Thread`
   object), as recorded.

   *What still refuses, by name, and why.* `nums.Where(n => n > 2).Sum()`,
   `people.Where(p => p.Age > 30).Count()`, `people.Select(p => p.Age).Max()`, `.ToList()` and
   `.ToArray()` of any LINQ chain now stop at the **terminal
   operator's own walls**, not at the intermediate: `Sum`/`Max`/`Min` over an iterator ask
   `source.GetType() == typeof(TSource[])` (`TryGetSpan`), and `Object.GetType()`'s body is
   `RuntimeHelpers.GetMethodTable`, a JIT placeholder that cannot be made in the program for a
   receiver the program does not have; `Count()`, `Any()`, `First()` over a `Where` and every
   `ToList`/`ToArray` span the list's array through `MemoryMarshal.GetArrayDataReference`, the
   placeholder then held for the user (`wip/spans-2026-10-24/`; taken 2026-10-31, section 8
   question 8). **A question for the user, not
   answered here:** `Object.GetType()` on an object *the interpretation built* is a question
   about a value it holds in its own representation (the 2026-09-24 line), but answering it
   means handing back a type handle where the program would see a `RuntimeType`, and
   `eval::intrinsic`'s rule names three families "and nothing else"; admitting it would answer
   `Sum`/`Max`/`Min`/`Average` over every iterator. **Decided by the user 2026-10-25: answer it,
   in the interpreter** -- `Object.GetType()` on an object the interpretation built is answered
   from the type the interpretation already holds for it, as a type value comparable by
   identity with `typeof(...)` and with a program `RuntimeType` (the existing `type_identity`,
   "A program `Type` compared with a type handle", below). Nothing is made or run in the
   program. This admits a fourth intrinsic family, *type identity of a value the interpretation
   holds*, and nothing wider: not `GetType()` on a program object (that is the program's own
   answer, made under `funcEval` as today), not reflection over the type value (members, names
   beyond what `type_identity` already reads) unless asked for separately. The reasoning the user
   accepted: the answer is the one the program's own code computes -- the interpreter runs
   `Enumerable.Sum`'s real IL over the program's real data, checked against the compiler and
   runtime as every built answer is -- and it changes nothing in the program, which is what a
   watch re-read at every stop must not do. **Built 2026-10-26** ("Built 2026-10-26 ...
   `Object.GetType()` on an object the interpretation built", below). *Considered and not chosen:* recreating the built iterator in
   the program and calling `Sum` there (breaks "never made in the program", and the user's own
   lambda has no code in the program to call), and Visual Studio's way, compiling the whole
   expression and running it in the program. **Recorded as a planned phase, not decided:** an
   opt-in "run it in my app" evaluation for an explicit request (the Debug Console under
   `always`, or a per-expression suffix, the inverse of Visual Studio's `, nse`), which would
   compile the expression -- lambdas included -- to IL from the binder's tree, load it into the
   program and call it there, for a user who wants its side effects or the app's own execution
   as the ground truth. The default stays interpreted. `nums.Where(...).Where(...)` stops at
   `ldftn` (predicate combining), `OrderBy(...).Select(...)` at a delegate comparison; both
   refused by name. (Both answer since 2026-10-31's second round: "Built 2026-10-31, second
   round", after question (d) below.)

   *Measured, difftest* (live): `linq` -- 7 always-arm rows moved, two classes triaged
   (`OrderBy(...).First()` answered 1, `gap` on netcoredbg; three refusals whose wall moved to
   the terminal operator, `gap` on hexdbg); the onRequest arm's watch rows still offer
   `CurrentManagedThreadId` (an implicit read never runs program code), unchanged.
   `collections`, `graphs`, `views`, `generics`, `comparer`, `members`, `display`, `shapes`,
   `nc-extensionmethods`, `nc-evalarraysindexers`, `nc-generic`, `nc-evaluate`: green, nothing
   moved (the interface walk and the extension fallback change no recorded row).

   *Tests.* `cargo test` 445 -> **449**, warning-free: `tests/built_chains.rs` +4 (a built
   `List<int>`'s property, indexer and method and the final refusal, all three modes; LINQ over
   built iterators against the compiler's table under `onRequest` and `always`, the walls named,
   `never`'s first-link refusal; inference through a class-typed lambda in all three modes; a
   bare call's links). Each fails with its change switched off (checked: the kept
   interpretation off -- three fail; class-typed inference off; the bare-call walk off; the
   extension fallback, the interface walk and the object-answering lambda off together, the
   three rows they carry probed failing).

   **Built 2026-10-26 (linux-x64): `Object.GetType()` on an object the interpretation built --
   the user's 2026-10-25 decision above** (`cil/src/memory.rs` `JitIntrinsic::BuiltType`;
   `cil/src/interp.rs` `invoke_with`; `eval/memory.rs` `jit_intrinsic`, `interface_target`,
   `implementation_on`). *What.* `Object.GetType()` whose receiver is a `Value::Built` -- an
   object, array or box this interpretation allocated -- is answered by the interpreter as
   `Value::TypeHandle` of the type it built the object as (a box's is the value's type, as the
   CLR's is; an array's is the array type). That is the type value `typeof` already makes, so
   `source.GetType() == typeof(TSource[])` in `Enumerable.TryGetSpan` compares the two by the
   identity `same_type` already settles (`Type.op_Equality` reaches `ceq` of two handles, then
   `isinst RuntimeType` on a handle, as before). It is asked where the admitted JIT placeholders
   are, after dispatch and on the argument *as it is* (a box, not what it holds); the method is
   named by `Memory::jit_intrinsic`, the answer computed by the interpreter, because only it can
   see its heap. Nothing is made or run in the program. **Not answered:** `GetType()` on a
   program object (`Value::Obj`), which goes on to its body and the program as before -- under
   `never`, `nums.Sum()` on the program's list still stops at `RuntimeHelpers.GetMethodTable`;
   on a string the evaluation holds (`Value::Str`) or an expression lambda, which no LINQ path
   asked; and the type value as a *result* -- `nums.Select(...).GetType()` is refused "it returns
   a 'System.Type', which is not rendered yet" (no reflection over the value, as decided).

   *A defect it uncovered, fixed* (`interface_target`): past `GetType()`, `Max`/`Min` call
   `TMinMax.Compare(x, value)` -- a `constrained.` call of a **static abstract interface member**
   (`IMinMaxCalc<T>.Compare`), and `double`'s and `decimal`'s reach `INumberBase<double>.IsNaN`
   and `IAdditionOperators<decimal>.op_Addition` the same way. An implicit implementation of a
   static member is a plain *static* method of the same name and parameters, never `virtual`;
   the walk accepted only virtual methods, found nothing, and the call was refused on the
   interface method's missing body. A static interface member is now implemented by a static
   method (an explicit one was already found through `MethodImpl`, which is why `int`'s `Sum`,
   explicit throughout, already ran).

   *Checked against the runtime.* Every answer below is the .NET 10 runtime's, from the corpus's
   own locals (`difftest/corpus/Linq`, new sources `bigs` `long[]`, `ratios` `List<double>`,
   `prices` `decimal[]`, `maybes` `int?[]`) and a scratch copy of the corpus types run with the
   .NET 10 SDK; under `onRequest` (REPL) and `always`: `nums.Select(x => x * 2).Max()` 18,
   `.Min()` 2, `.Sum()` 50; `nums.Where(n => n > 2).Sum()` 24, `.Average()` 6;
   `nums.Where(n => n > 3).Max()` 9; `nums.Take(2).Sum()` 8, `.Max()` 5; `nums.Skip(1).Average()`
   5; `people.Select(p => p.Age).Max()` 41, `.Average()` 34; `words.Select(w => w.Length).Max()`
   7; `bigs.Where(b => b > 4).Sum()` 3000000012, `.Max()` 3000000000, `.Min()` 5, `.Average()`
   1000000004; `bigs.Skip(1).Sum()`/`Max()`/`Min()`/`Average()` 12/7/5/6;
   `ratios.Where(r => r > 1).Sum()` 3.75, `.Max()` 2.25, `.Min()` 1.5, `.Average()` 1.875;
   `prices.Skip(1).Sum()` 12.25, `.Max()` 10, `.Min()` 2.25, `.Average()` 6.125 (decimal); an
   empty sequence's `Sum()` 0, and its `Max()`/`Min()`/`Average()` (int, double, decimal) the
   program's own `InvalidOperationException` ("Sequence contains no elements"), presented as a
   throw is presented today. The selector overloads (`people.Where(p => p.Age > 30).Sum(p =>
   p.Age)` 75, `.Average(p => p.Age)` 37.5) ask no span question and answered before. A built
   *array* answers `int[]`, so `new int[] { 4, 6 }.Sum()` now takes the span path and stops at
   the held `GetArrayDataReference` placeholder (question 1) instead of at `GetType()`.

   *What still refuses, by name.* `nums.OrderBy(n => n).Max()`/`.Sum()` get past `GetType()` and
   stop at the recorded delegate comparison in the ordered iterator's enumeration ("comparing a
   lambda from this expression rather than a delegate the debuggee holds with an object
   reference") -- answering that comparison (an expression lambda is a new delegate, so never
   reference-equal to one the program holds) is a separate decision, not taken here.
   **Decided by the user 2026-10-31 (question (d)), and built**: "Built 2026-10-31 ... question
   (d)", after this entry.
   `prices.Where(p => p > 2)` stopped inside the lambda (a decimal parameter was read on its own
   only as a C# primitive) -- **built 2026-10-26**, the next paragraph. The `int?` operators never bind: `maybes.Take(3)` is CS0411 "cannot
   be inferred", where C# infers `int?` from an `int?[]` -- a binder inference defect over a
   `Nullable<T>` element, not this increment's (and the nullable operators never ask `GetType()`).
   Under `never` every chain still stops at its first link (`CurrentManagedThreadId`), as
   recorded.

   *Measured, difftest* (live, linux-x64): `linq` gains 23 rows (int, long, double, decimal and
   `int?` sources, an empty sequence); sixteen classes, all fingerprinted: the always arm's
   answers `gap` on netcoredbg (split by netcoredbg's failure: its lambda parse, a bare HRESULT
   for an operator over an array, the recorded `TargetParameterCountException` on
   `nums.Take(2).Sum()`, a row that moved with `nums.Select(n => n * 2).Sum()`); the empty
   sequence's throws `gap` on netcoredbg; the three refusals above `gap` on hexdbg; the onRequest
   arm's watch rows offer `CurrentManagedThreadId`, `expected` (the mode's contract); the
   breakpoint line re-opened by the longer statement, `expected`; the new locals' collection
   views and paging hints, `gap` as recorded. `collections`, `views`, `nodeviews`, `basics`,
   `generics`, `nc-evaluate`: green live, nothing moved.

   *Tests.* `cargo test` 513 -> **515** (`--no-fail-fast` under three agents' load: 512 passed
   and three failed that pass alone -- `children`'s found-late timing, `procs` before this
   worktree had built `vscode-smoke/debuggee`, and `step_returns` when two of its tests built
   the `Returns` corpus at once): `cil` +1 (`get_type_on_an_object_we_built_is_its_type_and_on_a_program_object_is_not_answered`:
   a built object and a built array against `ldtoken`, and a program object not answered),
   `tests/built_chains.rs` +1 (`sum_max_min_and_average_over_an_iterator_ask_its_type_in_the_interpreter`:
   the table above under `onRequest` and `always`, the empty sequence's throws, the built
   array's next wall, the type value not shown, `never`'s program-object wall) and two adjusted
   (the old `GetMethodTable` assertion; `people.Select(p => p.Age).Max()` now answers). Each fails
   with its change switched off (checked: `BuiltType` off -- both fail; the static-member match
   off -- the `Max`/`Min` rows fail).

   **Question (d), decided by the user 2026-10-31: a lambda the expression wrote is never the
   same object as a delegate the program holds.** When CoreLib compares (`ceq`, `cgt.un`,
   `beq`, `bne.un`) a lambda the evaluator built against a reference the program holds, the
   answer is "not the same object": the lambda has no object anywhere -- nothing ever puts it in
   the program's heap -- so no program reference can be it. *Only that*: two program objects
   are compared as before (by reference), and nothing new is said about two lambdas or a lambda
   against null (both still refused, "comparing a lambda from this expression ...": neither was
   asked, and two lambdas are not simply their indices -- a capturing lambda evaluated twice is
   two delegates in C#, one index here). **A lambda against null was decided 2026-10-31, second round:
   `false`, it is never null; two lambdas stay refused.**

   **Built 2026-10-31 (linux-x64): question (d)** (`cil/src/interp.rs` `compare_branch`, one
   arm). *Where it is asked* (measured with `HEXDBG_EVAL_TRACE`): `OrderBy(..)`'s iterator, once
   enumerated, builds an `EnumerableSorter<TElement, TKey>`, and `ComputeKeys` asks
   `keySelector == EnumerableHelpers.IdentityFunction<TElement>.Instance` -- the expression's
   `Lambda(0)` against the program's cached identity delegate, a non-null `Obj`. It answers
   `false` now, and the key selector runs. *What it unlocks, measured: no final answer on its
   own.* Past the comparison, `EnumerableSorter.ComputeMap` fills its index map in
   `Enumerable.FillIncrementing` with `while (Unsafe.IsAddressLessThan(ref pos, ref end))` --
   a JIT placeholder nobody has admitted -- so every aggregate that sorts moves from the
   comparison to that placeholder, refused by name: `nums.OrderBy(n => n).Max()`, `.Min()`,
   `.Sum()`, `.Average()`, `.ElementAt(2)`, `.Count(n => n > 3)`, `.First(n => n > 3)`,
   `.Sum(n => n * 2)`, `.ToList()`, `.ToArray()`, `.Select(..).Sum()`, `.Where(..).Sum()`,
   `.Skip(1).First()`, `.Take(2).Sum()`, `.Distinct().Count()`, `.SequenceEqual(nums)`;
   `nums.OrderBy(n => -n).Max()`, `nums.OrderByDescending(n => n).Sum()`/`.ElementAt(1)`,
   `nums.OrderBy(n => n % 3).ThenBy(n => n).ElementAt(1)`, `words.OrderBy(w => w).ElementAt(2)`,
   `words.OrderBy(w => w.Length).Max(w => w.Length)`, `people.OrderBy(p => p.Age).Sum(p =>
   p.Age)`/`.ElementAt(1)`, `prices.OrderBy(p => p).Sum()`, `ratios.OrderBy(r => r).Max()`,
   `bigs.OrderBy(b => b).Min()`, `maybes.OrderBy(m => m).Max()`, `Spans.Some.OrderBy(n =>
   n).Max()`. Unchanged, because they never sort (`TryGetFirst`/`TryGetLast`/`TryGetCount`):
   `nums.OrderBy(n => n).First()` 1, `.Last()` 9, `.Count()` 5, `.Any()` true, `.Contains(7)`
   true, `.Reverse().First()` 9, `.ThenBy(n => -n).First()` 1, `words.OrderBy(w =>
   w.Length).First()` "al", `people.OrderBy(p => p.Age).First().Name` "Bo",
   `prices.OrderBy(p => -p).ElementAt(0)` 10, `dates.OrderBy(d => d).First()` 2024-05-01,
   `spots.OrderBy(s => s.X).First().Y` 2, `Spans.Empty.OrderBy(n => n).Sum()` 0 and `.Max()` the
   program's `InvalidOperationException` -- each the .NET 10.0.13 runtime's value. Other walls,
   not this one's: `nums.Order()` (catch rule in `GenericArraySortHelper.Sort`),
   `nums.OrderDescending()` (`Unsafe.AsRef`), `maybes.OrderBy(m => m).First()`
   (`Comparer<T>.Compare` with no IL). Under `never` every chain still stops at its first link
   (`CurrentManagedThreadId`). No other recorded row named the comparison (all adjudication
   files searched: only `nums.OrderBy(n => n).Max()` on `linq`).

   *What would unlock the aggregates, measured in a scratch build and not kept.* Answering
   `IsAddressLessThan` for two element pointers into the same array (an index comparison --
   arguably inside the 2026-09-24 line, as `Add` was, but no one has decided it) answers the
   rows whose sort is a quick-select: `nums.OrderBy(n => n).ElementAt(2)` 5, `nums.OrderBy(n =>
   -n).ElementAt(1)` 7, `nums.OrderByDescending(n => n).ElementAt(1)` 7, `.Skip(1).First()` 3,
   `.Take(2).Sum()` 4, `nums.OrderBy(n => n % 3).ThenBy(n => n).ElementAt(1)` 9,
   `people.OrderBy(p => p.Age).ElementAt(1).Name` "Ann" (each the runtime's); `Max`/`Min`/`Sum`/
   `Average`, `ToList`/`ToArray` and the rest then stop at `ldftn` (IL_002f of
   `EnumerableSorter<TElement, TKey>.QuickSort`, which makes a `Comparison<int>` over one of the
   sorter's own compare methods -- the sorter being an object the evaluation built -- for
   `Span<int>.Sort`), an opcode the interpreter does not implement (the same `ldftn` as
   `Where(..).Where(..)`'s predicate combining). So `OrderBy(..)` then an aggregate needs two
   more decisions or builds: the `IsAddressLessThan` placeholder, and a delegate made by
   interpreted code over a built object. **Both decided and built 2026-10-31, second round**
   (below).

   *Measured, difftest* (live, linux-x64): `linq` gains `nums.OrderBy(n => n).Sum()`,
   `.ElementAt(2)` and `.Count()`, appended; the always arm's `OrderBy(..).Max()`/`.Sum()`/
   `.ElementAt(2)` refused at `IsAddressLessThan` where sharpdbg answers 9, 25 and 5, `gap` on
   hexdbg; `.Count()` 5 against netcoredbg's lambda parse, `gap` on netcoredbg; the onRequest
   arm's three offered at `CurrentManagedThreadId`, `expected`.

   *Tests.* `cil` `a_lambda_is_never_the_same_object_as_a_program_delegate` (both orders, `ceq`,
   `cgt.un`, `beq`, `bne.un`; a lambda against null and two lambdas still refused; two program
   references compared as before), `tests/built_chains.rs`
   `an_order_by_s_key_selector_is_never_the_program_s_identity_delegate` (seven aggregates under
   `onRequest` and `always` refused at `IsAddressLessThan`, not at the comparison; the five that
   never sort answer). Both fail with the arm off.

   **Built 2026-10-31, second round (linux-x64): `OrderBy(..)` then an aggregate, and combined
   LINQ operators.** Three decisions of the user's, made on the measurement above.
   *(1) `Unsafe.IsAddressLessThan`*, admitted for two element pointers into the same array (the
   decision and its argument are next to the other admissions, "Decided 2026-10-31, second
   round", under the 2026-09-24 decision): `JitIntrinsic::AddressLessThan`, named by
   `jit_intrinsic` and answered in `invoke_with` as `i < j` for two `ManagedPtr::Element` (or
   two `BuiltElement`) of one array; anything else falls to the placeholder's sentence.
   *(2) A delegate made by interpreted code* -- interpreter capability, not a JIT placeholder.
   `ldftn`/`ldvirtftn` decode (`Instr::LdFtn`/`LdVirtFtn`) and push `Value::Function`, the method
   and instantiation the token names (`ldvirtftn` dispatches on the object first:
   `virtual_target` for a program object, `virtual_target_of_type` for a built one; a null
   receiver is the program's `NullReferenceException`). `newobj` on a constructor
   `Memory::delegate_type` names (the engine: `.ctor` of a type whose base chain reaches
   `System.MulticastDelegate`, the test `Invoke` already uses) pops the function pointer and the
   target and allocates `Built::Delegate { ty, target, function }` **in the interpreter's own
   heap**, as every object interpreted code builds; a native int it did not push with `ldftn` is
   refused. `Invoke` on it (`delegate_invoke`) interprets the method: with the target first where
   the method takes one more argument than `Invoke` (an instance method, or a static closed over
   its first argument), without it where it takes exactly `Invoke`'s (a static over a null
   target; an open-instance delegate over a non-null target is refused as not built); a value
   type's method over a box gets a pointer into the box. Its arguments are passed as they are,
   not opened as a lambda's are. It is compared **by identity only, which is exactly the CLR's
   `ceq` on two references**: two `newobj`s are two delegates, one is itself, and none is the
   expression's lambda (an allocation of this interpretation is never an object that existed
   before it -- the (d) rule's other half). It has no fields (`_target`, `_methodPtr` are the
   runtime's layout; a read is refused), `GetType()` answers its delegate type (`BuiltType`),
   and it **never reaches the program**: a call the interpreter would make there -- a method
   with no IL, a placeholder run itself -- that would be handed one, or a function pointer, is
   refused by name before anything is asked ("... a delegate that exists only in this
   evaluation and is never handed to the program"); an escalated frame already refuses any
   built object as an argument, and a built result is refused as every built result is.
   *(3) A lambda against null* answers `false` (`ceq`) / `true` (`cgt.un`): it is never null.
   Two lambdas stay refused (a capturing lambda evaluated twice is two delegates in C#, one
   index here). No corpus expression was found that asks it: 30 LINQ and `List<T>` operators
   with lambdas were probed with a trace on the arm, and none reached it -- the null checks
   CoreLib makes on a delegate argument are `brtrue`/`brfalse`, which already read a lambda as
   non-null.

   *What it unlocks, measured* (under `always`, and under `onRequest` in the REPL; every value
   the .NET 10.0.13 runtime's, from a scratch program over the corpus values, and sharpdbg's on
   the rows `linq` carries). Past `IsAddressLessThan`, the quick-select operators:
   `nums.OrderBy(n => n).ElementAt(2)` 5, `nums.OrderBy(n => -n).ElementAt(1)` 7,
   `nums.OrderByDescending(n => n).ElementAt(1)` 7, `.Skip(1).First()` 3, `.Take(2).Sum()` 4,
   `nums.OrderBy(n => n % 3).ThenBy(n => n).ElementAt(1)` 9, `people.OrderBy(p =>
   p.Age).ElementAt(1).Name` "Ann". Past `ldftn` (`EnumerableSorter.QuickSort`'s
   `Comparison<int>` over the sorter's `CompareAnyKeys`, then `Span<int>.Sort` ->
   `ArraySortHelper<int>.Sort`'s `try`, which no comparison throws in), the full sort:
   `nums.OrderBy(n => n).Max()` 9, `.Min()` 1, `.Sum()` 25, `.Average()` 5, `.Count(n => n > 3)`
   3, `.First(n => n > 3)` 5, `.Sum(n => n * 2)` 50, `.Select(n => n * 10).Sum()` 250, `.Where(n
   => n > 3).Sum()` 21, `.SequenceEqual(nums)` false, `.ToList().Count` 5, `.ToList()[1]` 3,
   `.ToArray().Length` 5, `.ToArray()[4]` 9, `.Reverse().Sum()` 25, `.Skip(2).Sum()` 21,
   `.Take(3).Max()` 5, `.TakeLast(2).Sum()` 16, `.Aggregate((a, b) => a * 10 + b)` 13579,
   `.All(n => n > 0)` true, `.Last(n => n < 9)` 7; `nums.OrderBy(n => -n).Max()` 9,
   `nums.OrderByDescending(n => n).Sum()` 25, `nums.OrderBy(n => n % 3).ThenBy(n => n).Last()` 5,
   `.ThenByDescending(n => n).ElementAt(0)` 9, `words.OrderBy(w => w.Length).Max(w => w.Length)`
   7, `.ElementAt(1)` "bo", `.Last()` "charlie", `words.OrderBy(w => w).First()` "al",
   `people.OrderBy(p => p.Age).Sum(p => p.Age)` 102, `.Max(p => p.Age)` 41,
   `people.OrderByDescending(p => p.Age).ElementAt(1).Name` "Ann", `people.OrderBy(p =>
   p.Name).Last().Age` 41, `people.OrderBy(p => p.Home.City).ThenBy(p => p.Age).First().Name`
   "Bo", `prices.OrderBy(p => p).Sum()` 13.75, `prices.OrderByDescending(p => p).ElementAt(1)`
   2.25, `ratios.OrderBy(r => r).Max()` 2.25, `bigs.OrderBy(b => b).Min()` 5,
   `Spans.Some.OrderBy(n => n).Max()` 15, `dates.OrderBy(d => d).Max()` 2026-01-02,
   `dates.OrderBy(d => d.Month).ElementAt(1)` 2025-03-09, `spots.OrderBy(s => s.X).Last().Y` 1,
   `.Sum(s => s.Y)` 10; a key selector that throws, `nums.OrderBy(n => 10 / (n - 5)).Max()`, the
   program's `DivideByZeroException`. Past `ldftn` in LINQ's `Utilities.CombinePredicates` and
   `CombineSelectors` (a closure object the evaluation builds over the two lambdas, and a
   `Func<,>` over its method): `nums.Where(n => n > 2).Where(n => n < 9).Count()` 3, `.Sum()` 15,
   `.First()` 5, `.Last()` 7, `.Max()` 7, `.Any()` true, `.ElementAt(1)` 3, a third `.Where(n =>
   n != 5).Sum()` 10, `words.Where(w => w.Length > 2).Where(w => w.Length < 7).Count()` 1,
   `people.Where(p => p.Age > 30).Where(p => p.Home.City == "Oslo").Count()` 2,
   `Spans.Some.Where(n => n > 4).Where(n => n < 15).Sum()` 8, `nums.Select(n => n * 2).Select(n
   => n + 1).Sum()` 55, `.First()` 11, `.Max()` 19, `nums.Where(n => n > 2).Select(n => n *
   2).Where(n => n > 10).Sum()` 32; and `nums.Where(n => n > 2).Where(n => 10 / (n - 5) >
   0).Count()` the program's `DivideByZeroException`, raised where the closure delegate is
   invoked. Under `never` every chain still stops at its first link (`CurrentManagedThreadId`).

   *What stays refused, by name.* `ToList()`/`ToArray()` over a `Where` (`nums.Where(n => n >
   3).ToList().Count`, `nums.Where(..).Where(..).ToList()`) at `Unsafe.As<TFrom, TTo>(ref
   TFrom)`, reinterpretation, which the 2026-09-24 line keeps refused and no decision has
   admitted; `ToList()`/`ToArray()` *as the answer* (`nums.OrderBy(n => n).ToList()`), the built
   result's refusal as ever; `nums.OrderBy(n => n).Distinct().Count()` at
   `RuntimeHelpers.GetMethodTable` (the self-calling placeholder, reached with a built object;
   not traced further); `nums.Order()` (the catch rule in
   `GenericArraySortHelper.Sort`: an `InvalidCastException` raised inside its `try` -- found,
   not diagnosed: the runtime sorts the same list without one, so it is likely an interpreter
   cast the runtime would not fail, and it is refused, not answered); `nums.OrderDescending()`
   (`Unsafe.AsRef`); `maybes.OrderBy(m => m).Max()` (`Comparer<T>.Compare` with no IL, its
   argument a struct copy); `words.OrderBy(w => w).ElementAt(2)` ("comparing a string this
   evaluation built ... with a string this evaluation built": two keys reach a reference
   comparison as text the evaluation holds rather than as the program's strings -- found, not
   traced; `First()` "al" never compares two keys by reference);
   `toSort.Sort((a, b) => ...)` (an element store into the program's list). No delegate the
   interpreter made has been seen on the road to a program call in the corpus; the refusal is
   pinned by a `cil` test.

   *Measured, difftest* (live, linux-x64): `linq` gains thirteen rows, appended; five classes,
   179 fingerprinted entries (`difftest/README.md`, "`OrderBy(..)` then an aggregate, and
   combined LINQ operators"); four entries pruned whose refusal text this tree cannot produce on
   any platform (three at `IsAddressLessThan`, one at the older lambda-comparison wall).
   `collections`, `views` green live; `generics` has one untriaged class not of this change
   (`noneInt.Value.type`, decision (b)'s declared type).

   *Tests.* `cil`: `is_address_less_than_orders_two_elements_of_one_array_by_index` (one past the
   last included; two arrays and a local refused), `a_delegate_interpreted_code_makes_is_invoked_by_interpreting_its_method`
   (closed over a built object; a static over null), `ldvirtftn_takes_the_override_the_built_object_provides`
   (and a null receiver's throw), `a_delegate_interpreted_code_makes_is_compared_by_identity`
   (itself, two `newobj`s, against a lambda), `a_delegate_interpreted_code_makes_is_never_handed_to_the_program`
   (a no-IL method and a placeholder, nothing asked of the program; a field read refused),
   `a_lambda_is_never_the_same_object_as_a_program_delegate` now with null in both orders and
   two lambdas (the same index) still refused, and `opcode`'s decode of the two opcodes;
   `tests/built_chains.rs`: `an_order_by_s_key_selector_is_never_the_program_s_identity_delegate`
   (the seven quick-select rows) and `a_delegate_interpreted_code_makes_is_invoked_in_the_interpreter`
   (twenty aggregates and combined operators, the throw, and three walls by name). Each fails
   with its change off (checked: the engine's `IsAddressLessThan` name off, the engine's
   `delegate_type` off, the escape check off, the built-against-lambda arm off).

   **Built 2026-10-26 (linux-x64): a decimal lambda parameter** (`eval/memory.rs`
   `DebuggeeMemory::lambda_arg`, `invoke_delegate`). *The defect.* The interpreter holds every
   decimal as a struct copy of `System.Decimal`'s three fields (`Value::Struct`, read by
   `decimal_of`), and a lambda's binding knew two readings -- a C# primitive for the fold and a
   live value for a member chain -- and neither for a struct copy, so `prices.Where(p => p > 2)`
   was refused inside the lambda: "'p' is this lambda's parameter and holds a 'a value type held
   by value', which is read through its members (p.Field) and on its own only as a C# primitive".
   *The fix.* A decimal copy is bound as the C# primitive a decimal *local* already is
   (`primitive_of` reads one as `CsValue::Decimal`), so the body is the fold's, as for an `int`:
   `p > 2` is C#'s decimal comparison over the literal converted implicitly to decimal (the
   operator C# binds is `decimal.op_GreaterThan`; the fold computes it with `eval::decimal`,
   checked against Roslyn's folding), and `p * 2` keeps decimal's scale (`3.0`, `27.50`). A
   decimal the body *answers* goes back as the `System.Decimal` struct the delegate returns
   (`decimal_value`), where it was refused "this lambda answered a 'decimal', which the
   interpreter's stack does not hold" -- `prices.Select(p => p * 2)` and `prices.Sum(p => p)`.
   Nothing new is made or run in the program.

   *Checked against the runtime.* Every answer is the .NET 10 runtime's, from the corpus's own
   locals (`pricesWhereSum`, `pricesWhereMax`, `pricesWhereAverage`, `pricesDoubledSum`, new) and
   a scratch program run 2026-10-26: under `onRequest` (REPL) and `always`,
   `prices.Where(p => p > 2).Sum()` 12.25, `.Max()` 10, `.Min()` 2.25, `.Average()` 6.125,
   `.First()` 2.25; `prices.Where(p => p > 2.25m).Sum()` 10; `prices.Where(p => p >=
   2.25m).Count()` 2; `prices.Select(p => p * 2).Sum()` 27.50, `.Max()` 20, `.Min()` 3.0,
   `.First()` 3.0; `prices.Select(p => p / 3).First()` 0.5; `prices.Select(p => p +
   0.10m).Sum()` 14.05; `prices.Select(p => p > 2).First()` false; `prices.Select(p =>
   (double)p).Sum()` 13.75 (double); `prices.Max(p => p * 2)` 20. In every mode, `never`
   included (no iterator, so no `CurrentManagedThreadId`): `Array.FindIndex<decimal>(prices, p
   => p > 2)` 1, `Array.Exists<decimal>(prices, p => p == 10)` true,
   `Array.FindLastIndex<decimal>(prices, p => p * 4 == 9)` 1 (9.00 equals 9 whatever the scale),
   `prices.Sum(p => p)` 13.75. Under `never`, `prices.Max(p => p * 2)` stops at
   `Type.get_TypeHandle`, a JIT placeholder, before any lambda runs.

   *The other value types, checked and not fixed* -- a different cause each, so reported rather
   than folded in. All three arrive as a struct copy too, and now refuse by their type's name
   (`'System.DateTime'`, `'Linq.Spot'`, `'int?'`) where the sentence read "holds a 'a value type
   held by value'". **`DateTime` and a user's struct** (`dates.FindIndex(d => d.Year == 2025)`,
   `spots.FindIndex(s => s.X > 3)`, `spots.FindIndex(s => s.Total == 11)`; .NET 10: 1, 1, 1; and a
   call, `s.Equals(s)`) are not
   primitives at all: their members want a *third* reading, the struct copy walked by
   `getter::copy_member` as a computed struct's members already are (`Error::Copy`), and an
   operator between two of them (`d > dates[0]`) is a user-defined operator over a copy, the
   binder's -- an increment of its own, **built 2026-10-26** ("Built 2026-10-26 ... a struct lambda
   parameter", the end of this section). **`int?`** (`maybeList.FindIndex(m => m > 5)` 2, `m ==
   null` 1, `m.HasValue` 0) is not a primitive the fold has: it has no nullable types and hands
   a lifted operator back (`PrimError::Lifted`), and binding an `int?` as its `int` or as `null`
   would answer `m > 5` and then hand an `int` back where the delegate returns a `Nullable<int>`
   (`maybeList.Select(m => m)`), a wrong answer rather than a missing one. With the binder's
   `int?[]` inference merged (the binder's defects, below), `maybes.Where(m => m > 100).Max()`
   reaches this parameter and is refused naming it (`'int?'`); its `linq` entry was re-recorded
   for the wording alone, same cause, `gap` on hexdbg. Found on the way, both the binder's, both
   refused by name, and both still there after that merge: `Array.FindIndex(prices, p => p > 2)` --
   `Array.FindIndex` without explicit type arguments, `words` included (and `Array.Exists`, seen
   before the merge) -- is CS0411 "cannot be
   inferred" where C# infers `T` from the `T[]` argument (with `<decimal>` written it answers);
   and `prices.Select(p => p.ToString())` / `nums.Select(n => n.ToString())` are CS0411 too, a
   call on the parameter not typed for output inference. Both **built 2026-10-26** ("Built
   2026-10-26 ... inference with a lambda", the end of this section).

   *Measured, difftest* (live, linux-x64): `linq` gains 3 rows (`prices.Where(p => p > 2).Max()`,
   `.Average()`, `prices.Select(p => p * 2).Sum()`); five classes, all fingerprinted: the always
   arm's four decimal-lambda answers `gap` on netcoredbg (its lambda parse); sharpdbg's answers to
   the three new rows `gap` on netcoredbg, the existing class; the onRequest arm's watch rows
   offer `CurrentManagedThreadId`, `expected` (the mode's contract); the breakpoint line
   re-opened by the longer statement (178/155), `expected`, once per hexdbg arm. The one entry
   recording the old refusal (`gap` on hexdbg) was removed: it fingerprints a sentence that can
   no longer occur.

   *Tests.* `tests/built_chains.rs` +1 (`a_decimal_lambda_parameter_is_read_as_the_decimal_it_is`:
   the table above under `onRequest` and `always`, the `Array` and selector rows in all three
   modes, and the `int?` refusal naming its type). It fails with each change switched off
   (checked: the decimal binding off -- the `Array.FindIndex<decimal>` row refused as before;
   the decimal return off -- `prices.Sum(p => p)` refused "the interpreter's stack does not
   hold"; the type's name off -- the `int?` row).

   **Built 2026-10-24 (linux-x64): `nameof` and `default`** (`eval/names.rs`; `eval/fold.rs`
   `Default`, `is_default_literal`, `default_operand`; `eval/mod.rs` `DebuggeeLeaves::leaf`'s
   `NameOf`, `default_rooted`; `eval/memory.rs` `zeroed_copy_of`). Two everyday Debug Console
   staples that fell to the Phase 1 catch-all; **no scenario asks either** (the scenarios were
   grepped for every form in this entry and the next: none), so nothing recorded moves and the
   order is the user's list.

   *What, as C# says it.* **`nameof(x)`** (§12.8.23) is the constant string of `x`'s last
   identifier; `x` is *bound* and never evaluated -- a parameter, a local (one that shadows a
   field included), a member through `this`, a static, a method group, a type (by C#'s lookup,
   `type_prefix`), a namespace, a member of a value or a type -- walked from declarations as
   the null-conditional walk types a chain: a local's type is its value's, a field's or a
   getter's is its declaration's, and no getter runs. It is a constant operand
   (`nameof(arg_test) + "!"`). Refused in C#'s words: CS0103, CS1061, CS0117, CS8081 for a
   literal, `this`, a call or a parenthesised name. **`default(T)`** (§9.3): a primitive's zero
   as a constant (`default(char)` is `0 '\0'`, `default(string)` a null *string*), a null of a
   reference type or of a `T?`, and **a struct's zero as a copy the evaluation holds**, shown
   as the user's 2026-10-24 decision shows every struct copy -- read-only, expandable to its
   fields, read through (`default(test_struct1_t).field_i1` is 0); a member of a null default
   is the program's NullReferenceException. **The `default` literal** takes its type from a
   cast (`(int)default`, `(string)default`) or from the other operand of `==`/`!=`
   (`this_i == default`), and from nothing else: every other operator is CS8310 over it, `&&`,
   `||` and a unary operator give it no target (CS8716), `default == default` is CS8315, bare
   `default` CS8716 -- each measured against the compiler, which is how the first version's
   `default + 1` = 1 was caught (C# refuses it). Nothing runs in the program for any of it, so
   every mode answers alike.

   *Checked against the compiler.* 54 expressions at `nc-evaluate`'s `BREAK4`
   (`test_this_t.func`), compiled and run on a copy of the corpus types with the .NET 10 SDK, the
   rejected lines' errors read off the build: hexdbg agrees on every value, type and refusal
   but two, both deliberate. **`nameof(System.Console)`** is `"Console"` to the compiler (the
   assembly is referenced) and **`nameof(System.nosuch)`** CS0234; at that stop
   `System.Console.dll` is not loaded, so a debugger cannot tell the two apart and refuses both
   with a sentence saying so ("no module the program has loaded declares ..."). And CS1061's
   trailing "(are you missing a using directive or an assembly reference?)" is left off, as
   the binder's own CS1061 leaves it.

   *Approximation, recorded:* `nameof(local.Member)` types the local by the value it holds, the
   runtime type, where C# uses the declared type; a member declared only on a subclass the
   variable is not declared as is answered where C# says CS1061. A name with type arguments
   (`nameof(List<int>)`) is refused by name.

   *Tests.* `cargo test` 449 -> **450**: `tests/names.rs` +1 (the compiler's table in all three
   modes; the namespace refusal; the zeroed copy expands), failing with `nameof` switched off
   and again with `default(T)` of a primitive switched off. No scenario moves.

   **Built 2026-10-24 (linux-x64): interpolated strings** (`eval/binder.rs`, the "Interpolated
   strings" section: `interpolate`, `alignment_width`, `hole_text`, `carried_text`;
   `eval/mod.rs` `DebuggeeLeaves::leaf`'s `Interpolation`). No scenario asks one.

   *The design question, decided by what the compiler emits.* `$"x{local}"` lowers to
   `String.Concat` when every hole is a string and to a `DefaultInterpolatedStringHandler`
   otherwise (M3a's distinction, above); neither is run. The handler rents its buffer from
   `ArrayPool<char>.Shared` -- program state, which the interpreter refuses to write -- and
   its `AppendFormatted<T>(value)` writes nothing for a null, the string for a string, and for
   anything else the value's own formatting. So each hole is evaluated as a call's argument is
   and turned into the text **this evaluator answers for `hole.ToString()`**: a primitive by
   `eval::intrinsic`, an object or a struct by its `ToString`, interpreted, with what that needs
   offered or made by the mode's rules. **The culture question is inherited, not re-decided**:
   `eval::intrinsic` formats a number invariantly and records that as a named divergence under
   a culture that overrides the number format; a hole's number is the same text. **An
   alignment** (`{x,5}`, `{x,-5}`) is padding to the width -- no culture in it -- and C#
   requires a constant (CS0150 otherwise). **A format string** (`{x:F2}`) is the value's
   `IFormattable.ToString(format, provider)` under the program's current culture, CoreLib's
   number formatting: **refused by name** rather than reimplemented (the compiler answers
   `"004"` for `{this_i:D3}`); on a string, which is not `IFormattable`, the handler ignores it
   and so does this. The result is a string operand (`$"{arg_test}" + "!"`).

   *Checked against the compiler.* 25 expressions at `BREAK4`, compiled and run on a copy of
   the corpus types: every value and refusal agrees, `{this_i:D3}` refused where the compiler
   answers. *Not done, found on the way*: a verbatim interpolated string (`$@"..."`, `@$"..."`)
   is refused with the Phase 1 sentence, not looked into; a hole that is a call returning `void` (`$"{TestVoidReturn()}"`)
   is C#'s compile-time CS1503, but here the call is evaluated first -- under `always` it is
   made in the program before the refusal -- which is the argument path's existing behaviour
   for any `void` argument, not this entry's; a hole that is `default(S)` of a struct is refused
   ("the hole ... is not evaluated").

   *Tests.* `cargo test` 450 -> **451**: `tests/interpolation.rs` +1 (the compiler's table in
   all three modes), failing with the interpolation switched off.

   **Built 2026-10-24 (linux-x64): `x is T`** (`eval/binder.rs` `is_type_test`; `eval/memory.rs`
   `is_instance_of`; `eval/mod.rs` `DebuggeeLeaves::leaf`'s `Is`). The type test the grammar
   already parsed (§12.12.12): the operand is evaluated as an argument is, and the answer is
   whether its value is non-null and its **runtime** type converts to `T` by a reference,
   boxing or unboxing conversion -- `T?` tests `T`, every non-null value is an `object`, every
   value type a `System.ValueType`, a primitive is tested as its framework struct
   (`arg_test is IComparable`), and an interface is the interface walk's answer, which refuses
   rather than answer `false` from an incomplete walk (`is_assignable`'s rule). `System.Enum`
   is refused by name (the hierarchy walk does not list it). A bool operand like any
   (`(arg_test is int) && this_i > 3`). Nothing runs. **Not built: patterns** (built
   2026-10-25, the "patterns" entry below) -- `is null`, `is
   not null`, `is not T`, and the declaration pattern `o is string s && s.Length > 3`, whose
   variable is in scope for the rest of the `&&`. The parser takes only a type after `is`
   (`ast::ExprKind::Is` says so), so these are refused as a parse with the Phase 1 sentence;
   they need the pattern grammar (with its Roslyn oracle corpus re-read) and a scope for the
   declared variable, the lambda scope's mechanism. *Checked against the compiler*: 22
   expressions at `BREAK4`, every one agreeing (`CS0837` for a lambda operand). *Tests.* `cargo
   test` 451 -> **452**: `tests/is_type.rs` +1, all three modes, failing with the test switched
   off. No scenario asks one.

   **Built 2026-10-24 (linux-x64): array creation, consumed** (`eval/binder.rs`, "Array
   creation": `Root::NewArray`, `new_array`, `best_common_type`, `Root::Refused`;
   `cil::Interpreter::build_array`; `eval/memory.rs` `type_id`, `zero_value`). `new int[] { 1, 2
   }`, `new[] { a, b }`, `new int[3]` (zeroed) and `new int[n] { ... }` build a
   single-dimensional array **in an interpretation's heap** -- each element evaluated as an
   argument is and converted to the element type as an argument is to a parameter, a
   constant by C#'s constant conversion (`new byte[] { 1, 2 }`) -- and hand it to the chain
   walk with its interpretation, exactly as `Where`'s iterator is (the entry above): `.Length`,
   `[i]`, a member of an element, a call on it (`new[] { 3, 1, 2 }.OrderBy(x => x).First()` is
   1). `new[]`'s element type is the elements' best common type, narrowly: one element's type
   that every element converts to implicitly, else CS0826.

   **How an array the interpreter holds renders, decided by the struct-copy rule's
   reasoning, not by a new rule.** The user's 2026-10-24 decision shows a struct copy read-only
   because a copy has no identity: what is shown is a value the program could equally hold.
   An array is an object, with identity; showing one shows an object the program does not have,
   which is question 8's stage 2 and is not decided. So **an array the expression built is
   consumed and never an answer**: `new int[] { 1, 2 }` alone is refused with the sentence every
   built object gets ("its result is a new 'int[]' that this evaluation built and the program
   does not have"), never shown as if the program held it. If stage 2 is decided, this follows
   it with no change of its own.

   *Checked against the compiler* (the `Linq` corpus types, .NET 10): 21 expressions agree,
   value and type, and the refusals are its sentences -- CS0847 (`new int[3] { 4, 5 }`), CS0826,
   CS0031 (`new byte[] { 300 }`), and **CS0178 for `new int[3][2]`**, which this parser read as an
   index into `new int[3]` and C# reads as a jagged array's (invalid) rank specifier: found by the
   compiler check, refused with its sentence (`(new int[3])[2]` is the index, 0). An index past
   the end is the program's IndexOutOfRangeException sentence. `new[] { 1, 2, 3 }.Sum()` stops at
   `Sum`'s `GetType()` wall (the LINQ entry); since 2026-10-26 `GetType()` answers `int[]` and it
   stops at the span path's `GetArrayDataReference` instead. *Not built*: multi-dimensional and jagged
   creation, an array as a call's argument (it is the end of its own chain there, so refused),
   object creation (`new T(...)`), collection initializers.

   *Tests.* `tests/built_chains.rs` +1 (all three modes; the LINQ rows under `onRequest` and
   `always`), failing with the creation switched off. No scenario asks one.

   **Built 2026-10-24 (linux-x64): tuple literals** (`eval/binder.rs` `Root::Tuple`,
   `tuple_literal`; `eval/mod.rs` `is_tuple_equality`). `(a, 2)` is a `System.ValueTuple<A, B>`
   built from metadata's zero (`zero_value`) with each element evaluated as an argument is and
   put in its `ItemN` field -- **a struct copy the evaluation holds**, so shown exactly as the
   user's 2026-10-24 decision shows every copy: read-only, expandable to its fields (an edit is
   CS1612), `ValueTuple.ToString` as its presentation where the mode makes what that needs
   (`{(4, 2)}` under `always`, the span inside it a placeholder; `{System.ValueTuple<int,
   int>}` under `never`), a member read through it. A written element name and one C# infers
   from a name element (§12.8.6's projection initializers) are aliases for `ItemN`:
   `(x: this_i, y: "s").y`, `(this_i, 2).this_i`. Two to seven elements (eight nest a `Rest`).
   *Refused by name*: tuple equality (`(a, b) == (c, d)`, §12.12.11, element by element -- the
   compiler answers `true`), an element with no type (`(null, 2)`). *Divergences, recorded*: the
   type is spelt `System.ValueTuple<int, int>` where C# says `(int this_i, int)`, and CS1061 for
   `(this_i, 2).Item3` is the binder's member sentence without the extension clause. *Checked
   against the compiler*: 11 expressions at `BREAK4`. *Tests.* `tests/tuples.rs` +1, all three
   modes, failing with the literal switched off. No scenario asks one.

   **Built 2026-10-25 (linux-x64): patterns after `is`, and `switch` expressions**
   (`csharp-expr` `ast::Pattern`, `parser.rs` "patterns"; `eval/patterns.rs`; small hooks in
   `eval/mod.rs` -- the fold's leaf, the scope around `evaluate_in`, `LambdaScope::visible` --
   and `eval/binder.rs` `pattern_input`, `declared_type`). The staples' `x is T` entry left
   patterns as a parse refusal; this is them.

   *The grammar, as Roslyn reads it.* Constants, types, declarations and `var`, `not`/`and`/
   `or` with parentheses, relational patterns, property patterns (extended `{ A.B: 1 }`
   included), positional, list and slice patterns, and `x switch { p when g => v, ... }`
   binding between unary and `*`. Every ambiguity is decided by Roslyn's own reading, probed
   with the oracle rather than recalled: a bare type or name after `is` stays the old
   `IsExpression` (`x is Color.Red` too) and everything else is a pattern; inside a combinator a
   dotted name is a constant (`not Color.Red`) and `int?` a type; `(1)` is a parenthesised
   *constant*, `(> 1)` a parenthesised pattern, `(Shade)1` a cast and `(A) or B` two patterns;
   **a `?` after a pattern's type is `Nullable` unless the token after the identifier that
   follows it would continue an expression** (`x is int? n` against `x is int ? a : b` and
   `x is A? b && c`, which Roslyn reads as a conditional), `and`/`or` after the `?` being
   combinators when an identifier follows them; `as` gets the same `?` rule. Found on the way
   and fixed: `}}` inside an interpolation hole closed two braces in C# and was an escape in
   the lexer (`$"{x switch { _ => 0 }}"`), and `int?[]` never parsed (`?[` is one token). The
   oracle (`tools/roslyn-oracle/Canonical.cs`) renders patterns; it was first checked to
   reproduce both committed readings byte for byte. Grammar corpus +145 lines: **1,536
   expressions compared**; swapping `and` and `or` precedence fails 20.

   *Bound, then matched -- the compiler's split.* A pattern is bound against the **static**
   type of what it tests before anything is compared: its constants are read (a literal, an
   enum member, a `const`, `nameof`, a cast to an enum, operators over those) and converted to
   that type with the compiler's sentence where they do not convert (CS0029, CS0031, CS0266,
   CS0664, CS0037; a value that is no constant is CS9135, `default` CS8505, a `null` operand
   CS8117), its types resolved and checked for a value that could ever pass (CS8121; `T?` in a
   pattern is CS8116), its members looked up (CS0117), relational patterns allowed on ordered
   types only (CS8781; NaN CS8782). Binding first is what makes `x is 1 or "a"` a refusal on an
   `int` even though the `1` matches, as it fails to compile. On `object`, an interface or an
   unknown type a constant is a test of the runtime type and then of the value (`boxed is 42L`
   is `false` for a boxed `int`). Matching reads and compares; a property pattern's getter is
   interpreted as every getter is, so nothing runs in the program and every mode answers alike.
   A `T?` is matched through `hasValue`/`value`, an enum by its `value__`.

   **Measured, and it overturned the first version: the static type of a local is its
   signature's, not `GetExactType`'s.** `ICorDebugValue2::GetExactType` on a reference answers
   the type of the object it points at, so `object boxed = 42` read as an `int` (and `boxed is
   string s` was refused CS8121) and a `test_parent` local holding a `test_child` as the child.
   `patterns::declared_slot_type` reads the local's LocalVarSig slot (named by the PDB), a
   captured local's field of the display class, a parameter's method signature; fields and
   chains are typed from their declarations as the null-conditional walk types them. Where
   nothing declares a type -- a lambda's parameter, a bare call, a display's scope, an awaiting
   caller -- the value's own type stands in and **no static refusal is made from it**, so such an
   operand is answered as an `object` would be (an approximation, recorded).

   *A declared variable* (`o is string s && s.Length > 2`) is in scope for the rest of the
   expression. Before evaluation `patterns::check` runs C#'s definite assignment (§9.4.4) over
   the whole expression -- `&&`, `||`, `!`, `?:`, C# 10's `== true`/`!= false`, the literal
   `true`/`false`, an irrefutable pattern's unreachable `false` state (`test_int is int i || i ==
   1` compiles), `not` swapping the states -- and refuses what C# refuses: CS0165, CS0841 (a use
   before its declaration), CS0128, CS0136 (a frame local or a lambda parameter of the same
   name), CS0103 (a name declared only in another `switch` arm), and **CS8780 exactly where the
   compiler puts it**, measured: a variable may be declared under `not` only while nothing but
   `not` and parentheses enclose it (`x is not string s`, `x is not (string s and { })` are
   legal, `x is (not string s) and { }` is not) and never under `or`. At evaluation the variable
   is bound when its pattern matches, in a scope keyed by the expression's text like the lambda
   scope, unbound before the pattern is tested again (a lambda body's second invocation, the
   next `switch` arm) and after its arm, and read as a lambda's parameter is. The fold still
   types the right side of a short-circuited `&&` and both branches of a `?:`; a variable that
   path reaches unassigned answers `PrimError::Unassigned`, which the short circuit takes as the
   value it was not going to use, and which a `?:` answers by its taken branch at that branch's
   own type (an approximation where the two branch types differ, recorded).

   *What never matches* is refused as the compiler refuses it -- CS8518 for `is`, CS8510 for a
   `switch` arm the arms before it cover or that cannot match -- by a value-set analysis: every
   integral type, `char`, `bool` and enum as integer ranges, `float` and `double` as ranges over
   their ordered bit patterns (so `> 2.02` is `>= next_up(2.02)`, NaN its own key, `±0` one
   value), `string` as finite or co-finite sets, and null. A type test is "every non-null value"
   when the static type converts to it and unknown otherwise, so the analysis refuses only what
   it proves. *Approximation, recorded:* a `decimal` is placed by its nearest double.

   *`switch`.* The governing value is bound against every arm first (the errors are the
   compiler's whichever arm is taken), the first arm whose pattern matches and whose guard holds
   is chosen, and the answer is at the arms' **best common type** (§12.11), typed from
   declarations and never by evaluating an arm not taken: `1 => 1, _ => 2.5` answers the double
   `1`, `1 => null, _ => "x"` a null `string`, `1 => "a", 2 => 3` CS8506. A switch that is the
   whole expression evaluates its chosen arm as any expression is, so an object stays live;
   inside a larger expression it is the fold's operand. An arm whose type cannot be worked out
   (a bare call) is refused by name when the answer is a primitive. No matching arm answers
   `SwitchExpressionException`'s own sentence ("Non-exhaustive switch expression failed to
   match its input."), carried as an `Error::Message` as a read through a null is -- **for the
   presentation work** (d249c41, not in this branch's base when it was written), which owns how
   a throw is answered. **Since 2026-10-26** it is that work's typed throw
   (`System.Runtime.CompilerServices.SwitchExpressionException`, section 8 question 4),
   answered as a throw whether the switch is the whole expression or an operand.

   *Not built, refused by name:* positional patterns (`(1, 2)`, `Point(1, 2)` -- `Deconstruct` or
   `ITuple`), list and slice patterns, a parenthesised designation (`var (a, b)`). *Also
   recorded:* where the compiler reports two errors (`A_string is > 1`: CS0029 and CS8781) the
   first is answered; enum equality (`e == Shade.Dark`) is not built anywhere in the evaluator,
   so an enum-typed pattern variable is bound without a primitive reading; a pattern variable
   used outside its arm whose name is also a field of `this` is CS0103 here where C# reads the
   field.

   *Checked against the compiler.* 342 expressions compiled and run with the .NET 10 SDK at the
   three stops the tests use (`nc-evaluate`'s `BREAK14`: 243; `memory`'s `look`: 66;
   `generics`: 33), the refusals' sentences read off the build: every value, type and refusal
   the tests hold agrees.

   *Tests.* `tests/patterns.rs` +3: 280 rows (195, 57, 28), all three `funcEval` modes; each
   fails with its part switched off -- pattern evaluation (447/138/78 rows), definite assignment
   (the 15 scope rows, 45), `switch` (90/18/6), the never-match analysis (48). `csharp-expr`'s
   `tests/parse.rs` +5 (the readings above, a hole's spans). The workspace: 510, warning-free,
   on the tree merged with the working branch. *difftest*: `linq`, `gates`, `nc-evaluate`,
   `collections`, `display`, `generics`, `members`, `views`, `shapes`, `usings`, `modern`,
   `nc-evalarraysindexers`, `nc-extensionmethods`, `nc-generic`, `nc-variables` green live,
   untriaged 0 in every pairing: no scenario asks a pattern or a `switch` expression, and the
   lexer, `as` and fold changes moved no recorded row. No scenario was added, as for the staples.

   **Built 2026-10-25 (linux-x64): the binder's four defects** (NEXT.md, "Found 2026-10-25";
   `eval/binder.rs` `boxing_targets`/`boxing_for`/`to_stack_boxed`, `candidates_on_type`,
   `continue_chain_typed`/`interface_declaring`/`through_interface`, `cast_to`/
   `conversion_exists`/`primitive_cast_of_object`; `eval/getter.rs` `read_instance`;
   `eval/memory.rs` `is_instance_of`; `cil` `Interpreter::build_box`; one hook in `eval/mod.rs`
   `evaluate_chain_reporting`). Measured on corpus `Basics` (`probe`) and `Enumerators`
   (`current`); four refusals where C# answers, none of them a decision.

   *1. Boxing in argument conversion* (§10.2.9). A value type -- a C# primitive computed or
   held by the program, a struct, a struct copy -- now reaches `object`, `System.ValueType` and
   every interface its type implements (a primitive asked as its framework struct, `Int32`'s
   rows), where `base_type_names` had deliberately listed nothing ("a value type reaches
   `object` only by boxing, which is an allocation"). The allocation is the **interpretation's**:
   `to_stack_boxed` boxes the argument in the call's own heap (`Interpreter::build_box`, what
   `box` makes), so nothing is made in the program and a call made in the program that is handed
   the box refuses it as an object the evaluation built (question 8's rule, unchanged).
   `Basics.Probes.Id<object>(7)` was a false CS1503; it answers 7. **Question 3 is not widened:**
   a struct reaching an *interface* parameter was already applicable and keeps its path (handed
   on as the struct; boxed at a `callvirt` by the interpreter, by step 5 in a made call); only the
   newly admitted `object`/`System.ValueType` targets box a struct, and they box it in the
   interpretation. Betterness learnt the boxing case of §12.6.4.7: `F(long)` beats `F(object)` for
   an `int` (the primitive converts to the boxing target, nothing converts back), against an
   interface the primitive does not implement neither is better (CS0121), and of two reference
   targets `object` is the worse. A box a method *returns* is now read at the type it holds,
   not at the `object` the signature declares (`returned`, `carry_value`, `getter::interpret_on`):
   it was "it returns a 'object', which is not rendered yet" for every boxed result.

   *2. Casts to reference types* (§12.9.7). `(object)5`, `(IEnumerable)numbers`,
   `((string)o).Length` were the Phase 1 catch-all: `walk` read no cast, and the fold takes only
   C# primitive targets. A cast whose target is not a C# primitive (or is `string` with links after
   it) is now a chain root, `Root::Cast`; a top-level `(string)x` the fold hands back is
   `evaluate_operator`'s. The answer, reading types and running nothing: a reference whose
   runtime type converts to `T` is the same live value, and the rest of the chain is **bound on
   `T`**; a null is a null of `T`; a primitive boxed to `object`, `System.ValueType` or one of its
   interfaces is carried as the value at the static type `T` (`Carried::Typed` with a type that
   is not `T?`), shown as the value at its own type -- as a box a call returns is shown -- and
   boxed again (in the interpretation) where it is passed; a reference whose runtime type does
   not convert is `the cast threw System.InvalidCastException`, the program's answer in the
   shape every throw has today; and where **no conversion exists between the static types** it
   is the compiler's CS0030 in its words (`conversion_exists`: implicit either way, or an
   interface against a class that could implement it -- a sealed class, an array, a string or a
   struct only to what it implements; a walk that cannot finish says "exists", so CS0030 is
   claimed only where proved). The operand's static type is `declared_type`'s; with none, the
   runtime type stands in for the check. *Refused by name, not built:* a cast to a value type
   (an unboxing, `(int)o`, or an explicit conversion to an enum or struct), and boxing a struct
   by a cast (a box of a copy). *Found and fixed on the way:* `is_instance_of` knew
   `System.Array`'s interfaces but not a vector's `IList<T>` family, so `numbers is IList<int>`
   answered **false** -- a wrong answer -- and the cast said CS0030.

   *3. `System.Array`'s members on an array* (§17.2.2). `candidates_on_type` started its walk at
   the array type, which has no class, and found nothing: `numbers.GetEnumerator()` was "'int[]'
   does not contain a definition". The walk now starts at `System.Array` (`this` is still the
   array), and `getter::read_instance` reads an array's properties on `System.Array`'s class:
   `Rank`, `LongLength`, `GetLength(0)`, `GetUpperBound(0)`, `IsFixedSize`, `SyncRoot`,
   `Clone()`, `Equals` answer under `onRequest`/`always`; under `never` those whose IL reaches
   `RuntimeHelpers.GetMethodTable` or `NativeLength` are refused at that placeholder, by name.
   `numbers.GetEnumerator()` itself builds an `ArrayEnumerator` and is refused as every object
   the interpretation built is (stage 2, not decided); `numbers.GetEnumerator().MoveNext()` is
   `true`.

   *4. Member lookup by the static type* (§12.8.7). `iterator.Current` on an `IEnumerator` local
   holding a compiler-generated iterator was refused "does not contain a field named
   'Current'": the iterator implements it explicitly, as `System.Collections.IEnumerator.Current`,
   and every lookup was by name on the runtime type. The chain walk now carries the **static
   type** of what it holds where it is known -- a local's or parameter's declared type
   (`name_declared_type`, the patterns work's `declared_slot_type`), a cast's target -- and
   follows it link by link from declarations (`static_step`). Where it is an interface that (or
   whose base interfaces, `interface_levels`) declares the member, the member is bound on the
   interface and the call dispatches through the interface map (`interface_target`, which
   already followed `MethodImpl`s): `get_Current` for a property, the method for a call.
   Elsewhere the lookup is on the runtime type, as before -- including the leniency that answers
   `((object)text).Length` where C# says CS1061 (recorded, unchanged). A Phase 1 member chain
   that needs this (`iterator.Current` has no call in it) is handed to the binder by
   `through_interface`, the one hook in `eval/mod.rs`; any other chain takes the Phase 1 walk
   exactly as before. `boxed.Current` (a `List<int>.Enumerator` the program boxed) answered 4
   through the struct's public `Current`; it is `IEnumerator.Current` now, still 4, and the box
   that getter makes is read as the `int` it holds.

   *Checked against the compiler.* Every expression in the two tests (76 rows, with the
   refusals) was compiled and run with the .NET 10 SDK on a copy of the corpus types, the
   CS0030/CS1503 sentences read off the build: every value, type and refusal agrees, the
   InvalidCastException rows included (the runtime's own message, "Unable to cast object of
   type 'Basics.Node' to type 'System.String'.", is not reproduced: the refusal names the
   exception, as a call's throw is named).

   *Found, not fixed* (all three fixed 2026-10-26, "the binder's follow-ups" below).
   `numbers.GetValue(2)` under `onRequest`/`always` is still "it returns a
   'object', which is not rendered yet" -- its `InternalGetValue` is made in the program, and a
   made call's `object` return holding a box is read unboxed; `numbers.LongLength` and
   `ArrayEnumerator.MoveNext` under `never` refuse with a bare `QueryInterface failed:
   E_NOINTERFACE` (an `Unsafe.As<RawArrayData>` read of an array object), an interpreter
   message that names no cause; `((object)5) + 1` is still the Phase 1 sentence where C# says
   CS0019.

   *5. A nullable type argument* (§12.6.3; found 2026-10-26 by the `Object.GetType()` work on
   corpus `Linq`'s `maybes`, an `int?[]`). `bind`'s inference unified `TSource` with `int?` from
   the array's `IEnumerable<int?>` and then asked `named_type_of` for a live type of that name,
   which it has none for, so `maybes.Take(3)` -- and every LINQ operator over `int?` -- was
   CS0411. `inferred_type_of` builds `System.Nullable<T>` over `T`'s type; any other constructed
   name is still not inferred. Under `always` `maybes.Take(3).Sum()`/`.Max()` compute the
   program's 12 and 8 but render as the `Nullable<int>` copy they are, `{12}` -- a presentation
   gap of struct copies, triaged `gap` (fixed the same day: follow-ups, item 1);
   `maybes.Where(m => m > 100).Max()` now stops at the lambda's `int?` parameter (a lifted
   comparison over a Nullable parameter is not built; built the same day: follow-ups, item 2),
   `gap`; under `onRequest` all three are offered at `CurrentManagedThreadId` like every
   neighbouring chain, `expected`. `tests/nullable_inference.rs` +1, all three modes, failing
   with `inferred_type_of` switched off (CS0411 under `never`, the first mode run).

   *Tests.* `tests/binder_basics.rs` +3 (boxing, 18 rows; `System.Array`'s members, 15; casts,
   34) and `tests/enumerators.rs` +1 (9 rows, the file the corpus's header already named), all
   three `funcEval` modes; each fails at its own measured row with its change switched off
   (checked: `Basics.Probes.Id<object>(7)`, `numbers.GetLength(0)`, `(object)5`,
   `iterator.Current`, each under `never`, the first mode run).

   **Built 2026-10-26 (linux-x64): the binder's follow-ups.** What the four defects' work left
   ("Found, not fixed" above, and the fifth item's two gaps), in its order.

   *1. A `Nullable<T>` result renders as its value.* A call the interpretation runs that
   returns a `Nullable<T>` (`maybes.Take(3).Sum()`, `Max` over an empty `int?` sequence) hands
   back a struct the interpretation holds, and a struct copy renders by the 2026-10-24 rule:
   `{12}` (its `ToString()` in braces, under `onRequest`/`always`) or `{int?}` (under
   `never`), expandable to `hasValue` and `value`. A `Nullable<T>` the program holds was
   already right (`values::nullable`: the value, at `T?`, or `null`), and that is what sharpdbg
   and Visual Studio show for a func-eval's result. Now `memory::struct_copy` marks a
   `System.Nullable`1` copy (`StructCopy::nullable`, by the type's name, not by a field named
   `hasValue`) and gives it the text a live one has: `null`, or its `value` field's text (a
   number, an enum's name, a decimal, a struct's own text). `values::copy_variable` shows it
   unexpandable at `T?`; a `Nullable<S>` with a value expands as the `S` it holds (the copy's
   `value` field, re-read by path), as a live one does. A member of it is still read from the
   copy, so `maybes.Take(3).Sum().Value` is 12 and `.HasValue` true; a nullable *field* of a
   copy was already flattened (`copy_field`). Checked on the .NET 10 runtime: `Take(3).Sum()`
   12, `Take(3).Max()` 8, `Skip(3).Max()` null, `Take(0).Sum()` 0. `tests/nullable_inference.rs`
   +1 (7 rows, `onRequest` and `always`), failing with the mark off at its first row (`{12}`).
   `linq`'s eight `gap on hexdbg` rows are re-triaged: the two `.result`s now agree with
   sharpdbg, and the pairing with netcoredbg is its own recorded HRESULT, `gap on netcoredbg`.

   *2. Lifted operators* (§12.4.8). `maybes.Where(m => m > 100).Max()` stopped at the lambda's
   `int?` parameter, but the cause was not the lambda: **no operator over a `T?` was built
   anywhere.** `someInt > 3` on a `Nullable<int>` local was the Phase 1 catch-all too, because
   `primitive_of` reads no `int?` and the fold's `PrimError::Lifted` is a hand-back. Now the
   fold's `Operand` carries `lifted` (its type is `T?`; no value is `Null` with `null_of` the
   `T`), and `fold::lifted_unary`/`lifted_binary`/`lifted_conditional`/`lifted_coalesce` give
   C#'s rules: the operator is the one `T` has, so its result type and every CS0019/CS0023 are
   `T`'s with a `?` (the compiler's sentences); arithmetic, bitwise, shift and unary
   operators answer no value when an operand has none, else a `T?`; `bool?` `&`/`|` are
   three-valued (§12.13.5); `==`/`!=` are a `bool` (two nones equal); `< > <= >=` are false
   with a none; `&&`/`||` are CS0019. `??` (§12.15) answers `A0` where the right converts to
   it (`someInt ?? 0` is an `int`), else `A`, else `B`; `?:` (§12.18) takes the branch the
   other converts to, else CS0173; `(int)noneInt` is the runtime's InvalidOperationException
   ("Nullable object must have a value.", `PrimError::NoValue`, answered as a throw since the
   throw presentation merged, `thrown_type`; inside a lambda -- `maybes.Where(m => m.Value >
   4).Count()` -- the body's throw is raised by the interpreter where the delegate was
   invoked, `cil::Memory::delegate_threw`, so the whole expression threw, as in the program); `default(int?)` and `x == default` against a `T?` are no value. A
   `Nullable<T>` local becomes such an operand in `DebuggeeLeaves` (`lifted_of`), and a lambda
   parameter in `LambdaLeaves` (`lifted_parameter`) once `DebuggeeMemory::lambda_arg` binds a
   `Nullable<T>` copy as its value or `Null` under `T?` (in the arm the decimal-parameter work
   gave other structs; built on that branch, merged first). `m.HasValue` and `m.Value` of such
   a parameter answer from the value in hand. A rendered `T?` is its value or `null`, typed
   `T?` (`folded`). *Not built, refused by name or handed back as before:* a `T?` result of
   a lambda (`maybes.Where(m => m)`, `Select(m => m + 1)`: it would go back to the program's
   code as a `Nullable<T>`, which is not built, and `Select`'s output type is not inferred
   over one); a `T?` passed on as an argument (overload resolution would see its `T`); any
   member of a parameter beyond `HasValue`/`Value` (`GetValueOrDefault()`); a cast to `T?`
   (`(long?)someInt`), which the binder's cast root takes first and refuses as a cast to a
   value type -- **these three built the same day, item 2a below**; `3 + null` with no `T?` operand, whose hand-back is recorded in `nc-evaluate`
   and is left as it was. `maybes.Count(pred)` on the array reaches
   `MemoryMarshal.GetArrayDataReference`, the JIT placeholder recorded elsewhere, so the
   tests use `Where(...).Count()`. Every row was compiled and run with the .NET 10 SDK on a
   copy of the corpus locals, the refusals read off the build. `tests/lifted.rs` +2 (30 rows
   on corpus `Generics` under `never` and `always`; 12 on `Linq`'s `maybes` under `onRequest`
   and `always`), failing with the two leaves switched off (`someInt > 3`, `m * 2 == 16`);
   `fold::tests` +2 (`bool?`'s three-valued `&`/`|`, the untyped null, the explicit
   conversion), with a table of `T?` leaves. `linq`'s `maybes.Where(m => m > 100).Max()` under
   `always` now answers `null`, `int?`: sharpdbg's answer, `gap on netcoredbg`.

   *2a. The nullable follow-ups* (built 2026-10-26, linux-x64, an agent worktree): the three
   refusals item 2 named, in its order. Every value and sentence below was compiled and run
   with the .NET 10 SDK (10.0.402, runtime 10.0.13) on a scratch copy of the corpus locals.
   - **A cast to a primitive's `T?`** (§10.6, the explicit and implicit nullable conversions).
     The cause was only the order: the fold has had a nullable-cast arm since item 2, but
     `binder::walk` took every cast to a non-primitive type as `Root::Cast` first, and
     `cast_to` refused a value type. A cast to a primitive's `T?` with nothing after it is now
     the fold's (with a member after it, `((long?)someInt).HasValue`, it is still the walk's,
     refused by name as before). The arm now asks the compiler's question of the types before
     any value -- `(bool?)noneInt` is CS0030 though there is nothing to convert -- and names
     both sides as written: `Cannot convert type 'int?' to 'bool?'`, `'string' to 'int?'`,
     `'bool' to 'int?'`. `(long?)someInt` 7 `long?`, `(int?)5` 5, `(int?)null` and
     `(long?)noneInt` null, `(int?)2.9` 2, `(decimal?)someInt` 7. Not modelled, as for the
     non-nullable cast: CS0221 for a constant that does not fit (`(byte?)300`; the fold wraps).
   - **`GetValueOrDefault()` and `GetValueOrDefault(x)`.** On a local it already answered (the
     binder's call on the program's `Nullable<int>`, interpreted; now pinned by tests). On a
     lambda's `T?` parameter, `eval::get_value_or_default` answers from the value in hand: the
     value, else `T`'s zero, else `x` converted to `T` by an implicit numeric or constant
     conversion; the argument is evaluated either way, as a call's is. Otherwise the compiler's
     CS1503 (`Argument 1: cannot convert from 'long' to 'int'`, `'<null>' to 'int'`) and
     CS1501 (`No overload for method 'GetValueOrDefault' takes 2 arguments`). Any other member
     of the parameter is refused by name as before (`m.GetValueOrDefault().ToString()`,
     `m.Equals(4)`) -- **built 2026-10-31** ("Built 2026-10-31 ... the `T?` family", item 2). `maybes.Where(m => m.GetValueOrDefault() > 3).Count()` 2,
     `GetValueOrDefault(9) > 5` 2, `GetValueOrDefault() == 0` 1.
   - **A `T?` passed on to a call taking `T?`.** Three causes. (i) Inference: `unify` had no
     rule for a parameter rendered `!!0?` (`Nullable<T>`), so `Nullable.Compare(someInt,
     noneInt)` was CS0411; §12.6.3.9/.10 infer from a `U?` argument by its `U`, and a `U` that
     is not nullable binds nothing (`Nullable.Compare(3, 4)` stays CS0411, as in C#). (ii)
     Applicability: `conversion` knew no implicit nullable conversion (§10.6.1), so
     `Nullable.Compare(someInt, 3)` was CS1503 `'int' to 'int?'`; a `T` or `T?` now reaches a
     `U?` where `T` reaches `U` (identity, implicit numeric, a constant that fits), primitive
     `T` only, and a `T?` still reaches no non-nullable. (iii) The value: a lifted operand
     (`someInt + 1`, `(long?)someInt`) and a lambda's `T?` parameter (`m`, `m + 1`) were
     refused as arguments; each is now typed `T?` (`Carried::Typed`, never its `T`), and
     `to_stack` puts it on the interpreter's stack as the `Nullable<U>` the callee reads,
     made by `DebuggeeMemory::nullable_value` (`hasValue`, `value`, interned under the field
     tokens a `ldfld` resolves; the value converted to `U`, or `U`'s zero with `hasValue`
     false). A `Nullable<T>` the program holds already went on as itself. A typed `T?` that
     would reach a reference type (`object`, an interface: a boxing of a nullable) is refused
     by name, never answered with a CS1503 C# would not give -- **built 2026-10-31** ("Built
     2026-10-31 ... the `T?` family", item 4). `Nullable.Compare(someInt,
     noneInt)` 1, `(noneInt, someInt)` -1, `(noneInt, null)` 0, `(someInt, 3)` 1,
     `(someInt + 1, someInt)` 1, `((long?)someInt, 9L)` -1, `Nullable.Equals(someInt + 0, 7)`
     true, `(someInt, 3L)` CS1503 `'long' to 'int?'`; `maybes.Where(m => Nullable.Equals(m,
     8)).Count()` 1, `Compare(m, 5) > 0` 1, `Compare(m, null) == 0` 1, `Compare(m + 1, 5) ==
     0` 1, `Compare(m * 2, 16L) == 0` CS1503. A comparison of two values reaches
     `Comparer<int>.Default`, whose type initializer `never` does not run (refused by name) and
     `onRequest` offers.
   Not taken here: a lambda that *returns* a `T?` (`Select(m => m + 1)`), another agent's
   (`invoke_delegate`/`lambda_arg`) -- **built 2026-10-31** ("Built 2026-10-31 ... the `T?`
   family", item 1). `tests/lifted.rs` +2 tests and +12 rows on `Linq` (now
   five: 19 rows of casts and `GetValueOrDefault` on `Generics` under `never` and `always`,
   11 of passing on, 24 on `Linq` under `onRequest` and `always`), each failing with its
   change switched off (the walk's exclusion: `(long?)someInt`; the parameter's
   `GetValueOrDefault`; the `!!0?` rule: `Nullable.Compare(someInt, noneInt)` CS0411; the
   nullable conversion: `Nullable.Compare(someInt, 3)` CS1503). difftest: nine rows on
   `generics` and four on `linq` (difftest/README.md, "The nullable follow-ups"); sharpdbg
   agrees with every value, netcoredbg parses no nullable cast and evaluates no lambda.

   *3. Oracle evidence for the four defects' rows.* `difftest/scenarios/enumerators.json` (new,
   corpus `Enumerators`) and five rows appended to `basics` (difftest/README.md, "The binder's
   follow-ups"). sharpdbg agrees with every answer the binder gives -- `iterator.Current` 7,
   `(object)5` 5, `Id<object>(7)` 7, `numbers.GetLength(0)` 5, both failing casts an
   InvalidCastException -- and is ahead on one: `numbers.GetEnumerator()`, which it makes in
   the program and shows as `{System.ArrayEnumerator}`, where this refuses the object its
   interpretation built (question 8, stage 2). The new scenario also raised one presentation
   question, not decided: an iterator's expansion lists the lowering's `<>1__state`-style
   fields, which netcoredbg hides by design (`gap` on hexdbg, recorded and raised).

   *4. The three "found, not fixed".* **`((object)5) + 1`** is the compiler's CS0019
   (`user_operator`): an operand whose static type is `object` -- a cast's target, carried as
   `Carried::Typed` -- has no operator but reference equality between references and
   concatenation beside a `string`, so anything else is `none_applies`'s CS0019/CS0023, word
   for word against a .NET 10 SDK build (`+`, `==` against an `int`, `>`, unary `-`, either
   side); the two that could apply keep the sentence they had. Only a cast's `object` is
   seen: a live reference cast to `object` is carried at its runtime type (the recorded
   leniency of item 4 above), so `(object)text + 1` is still the old sentence where C# says
   CS0019. **`numbers.GetValue(2)`** is 4, `int`, under `onRequest`/`always`: a made call's
   `object` return that is a reference to a box (`memory::reference_to_box`) now stays the
   reference on the interpreter's stack (`answered`), where `to_stack` had peeled it to the
   bare `int` and the caller's `object` signature had nothing left to read it by; the box is
   the program's own (the call made it there), so it renders at the type it holds. Only a
   call *declared* to return `object` (`returns_object`): a value type's result comes back
   as a handle to a box of it too, and that is the value, read as before -- the first cut
   kept every box a reference and `Exception.StackTrace` failed on an `and` over a made
   enum (`funceval_escalation.rs` caught it). **`numbers.LongLength`** under `never` (and
   `ArrayEnumerator.MoveNext`, and every `NativeLength` read) is refused in words:
   `read_field` on an object that is no `ICorDebugObjectValue` -- an array read through
   `Unsafe.As<RawArrayData>` (CoreLib `Array.CoreCLR.cs`, `NativeLength`) -- names the field,
   the receiver and the reinterpretation, where the `?` on the cast surfaced a bare
   "QueryInterface failed: E_NOINTERFACE". Not answered: the length is a fact of the runtime's
   layout, and reading it there is a decision, not this fix. `tests/binder_basics.rs` +9 rows
   (five operators, `GetValue(2)` and its `ToString()`, and the two `never` refusals), each
   failing with its change switched off; `basics` asks `numbers.GetValue(2)` and
   `((object)5) + 1` (sharpdbg: 4, and the same CS0019 sentence).

   **Built 2026-10-26 (linux-x64): inference with a lambda, and a struct lambda parameter.**
   The two binder defects and the struct case the decimal-parameter entry above left, each
   refused before by name (CS0411, or the parameter's type).

   *1. `T` from an array argument* (§12.6.3.9/.10; `binder.rs` `unify`, `split_array`).
   `Array.FindIndex(prices, p => p > 2)` was CS0411 where C# infers `T = decimal` from the
   `decimal[]` in the first phase and then checks the lambda against `Predicate<decimal>`.
   The cause: `unify` matches a parameter's rendered type against the argument's by
   descending constructed names (`IEnumerable<!!0>` against `IEnumerable<int>`), and an array
   name is not one -- `!!0[]` against `decimal[]` compared as two plain names, unequal, and
   bound nothing, so `T` was unfixed and the lambda was never typed. `Array.Exists`,
   `FindLastIndex`, `TrueForAll` and every `T[]` parameter shared it. Now an array parameter
   infers from an argument that is an array of the *same rank* by its element type (the
   outermost rank first, so `!!0[]` against `int[][]` is `int[]`); another rank, or no array,
   infers nothing. Inference over the element is exact, which is the spec's rule for a value
   type and the same answer as its lower-bound rule for the reference elements a watch meets.

   *2. `TResult` from a call in a lambda body* (§12.6.3.7; `binder.rs` `lambda_call_type`,
   `lambda_expression_type`, reached from `declared_chain_type`). `prices.Select(p =>
   p.ToString())` and `nums.Select(n => n.ToString())` were CS0411: output type inference typed
   a body's literals, operators, casts and member chains, never a call, so `TResult` stayed
   unfixed. Now an instance call in the body is typed by the declaration it binds to, **never
   by running it**: the receiver is any typed piece of the body (a parameter of either kind,
   a member chain, another call -- `n.ToString().Length`), each argument typed the same way,
   and the candidates are the receiver type's own non-generic instance methods of the name (a
   primitive's are its framework struct's: `int.ToString()` is `System.Int32`'s) whose
   parameters take the arguments by identity or an implicit numeric conversion; they must
   agree on one return type. An extension or generic method, a named argument, overloads that
   would need §12.6.4's betterness to choose between, and `void` leave `TResult` unfixed and
   the call CS0411, as before -- not bound to a guess. Typing only; what the body then does at
   run time is the lambda's business as before: `nums.Select(n => n.CompareTo(5)).Sum()` now
   binds (`TResult = int`) and stops at the recorded wall for a method other than
   `ToString()` on a computed int.

   *3. A struct lambda parameter* (`memory.rs` `lambda_arg`; `mod.rs` `LambdaArg::copy`,
   `LambdaLeaves`, `evaluate_lambda_body`, `not_folded`; `binder.rs`
   `evaluate_as_value_from_copy`, `operator_as_value`, `scoped_argument`). A `DateTime` or a
   user's struct reaches the lambda as a `Value::Struct` the interpretation holds, with neither
   of a parameter's two readings (a C# primitive, a live value), and `dates.FindIndex(d =>
   d.Year == 2025)` was refused by the type's name. `LambdaArg` gains the **third reading**,
   the struct copy (`values::StructCopy`, built by `struct_copy` as a computed struct's is):
   a chain from it is the copy's own walk -- a field from the copy, a property's getter and a
   call interpreted against it (`getter::copy_member`, `Error::Copy`), so `d.Year`, `s.X` (an
   auto-property's backing field), `s.Total` (computed) and `s.Dot(s)` answer; passed on as an
   argument it is the copy (`copy_arg`); and **an operator over it is the one its type
   declares** (§12.4.4): the fold hands a copy back (`NotPrimitive`), and
   `evaluate_lambda_body` binds the operator through `user_operator` exactly as for two locals,
   the copy one operand and a struct the program holds the other (`d > dates[0]`, `s >
   spots[0]`). **A copy is read-only, as the user decided for every copy**; nothing is made or
   run in the program for it. `Nullable<T>` keeps the lifted reading the int? work gave it
   (merged first; this change leaves that arm as it was). *Not built, refused by name:* a body
   that answers the copy itself (`spots.Select(s => s)`: handing a struct back to the
   program's code), and a chain from it that ends at a struct (`'s.Pos' is a ...`) -- both
   **built 2026-10-26** ("Built 2026-10-26 ... the struct-copy follow-ups", below).

   *Checked against the compiler and runtime.* Every expression was compiled with the .NET 10
   SDK and run, on the corpus program's own locals (new: `pricesIndexOver2`, `wordsIndexOver3`,
   `pricesFirstText`, `numsLastText`, `dates` a `List<DateTime>`, `spots` a `List<Spot>` of a
   readonly struct with an auto-property, a field, a computed property, a method and two
   operators, and eight answers over them) and a scratch program over the same values. In
   every mode: `Array.FindIndex(prices, p => p > 2)` 1, `Array.FindIndex(words, w => w.Length >
   3)` 0, `Array.Exists(prices, p => p == 10)` true, `Array.FindLastIndex(words, w => w.Length
   == 2)` 3, `Array.TrueForAll(prices, p => p > 1)` true; `dates.FindIndex(d => d.Year ==
   2025)` 0, `(d => d.Month == 1)` 2, `(d => d > dates[0])` 2, `dates.FindLastIndex(d => d <
   dates[2])` 1; `spots.FindIndex(s => s.X > 3)` 1, `(s => s.Y == 7)` 2, `(s => s.Total ==
   11)` 2, `(s => s.Dot(s) > 50)` 2, `(s => s > spots[0])` 1; `spots.Exists(s => s.X * s.Y ==
   28)` true; `spots.TrueForAll(s => s.Total > 2)` true. Under `onRequest` (REPL) and `always`
   (an iterator's `CurrentManagedThreadId`): `prices.Select(p => p.ToString()).First()` "1.5",
   `.Last()` "10"; `nums.Select(n => n.ToString()).First()` "5", `.Last()` "7", `.Count()` 5;
   `nums.Select(n => n.ToString().Length).Sum()` 5; `people.Select(p =>
   p.IsOlderThan(30)).First()` true; `people.Select(p => p.Name.ToString()).First()` "Ann";
   `spots.Where(s => s.X > 3).Sum(s => s.Y)` 8; `dates.Select(d => d.Month).Sum()` 9;
   `spots.Select(s => s.Total).Max()` 11. (`spots.Where(...).Count()` stops at the recorded
   `GetArrayDataReference` placeholder of a `Where` over a `List`, so the corpus row is a
   selector `Sum`.)

   *Measured, difftest* (live, linux-x64, after merging the throw presentation): `linq` gains
   12 rows (the inference and struct rows above that the corpus computes); six classes, all
   fingerprinted: netcoredbg's lambda parse, `gap` on netcoredbg -- against sharpdbg (which
   answers all twelve, each the runtime's), against the always arm (the same twelve answers),
   and against the onRequest arm's eight eager rows; the onRequest arm's four iterator rows
   offered at `CurrentManagedThreadId`, `expected` (the mode's contract), with their
   `presentationHint` `{"lazy": true}` under the recorded presentationHint note, `expected`; the
   breakpoint line re-opened by the longer statement (205/176), `expected`, once per hexdbg
   arm; the new locals' collection views (`dates`, `spots`) and the five locals they moved two
   places (`toSort`, `bigs`, `ratios`, `prices`, `maybes`), `gap` as recorded, per pairing. The
   entries for the five locals' old paths are left (stale, reported by `--stale`), as earlier
   reorders left theirs.
   `basics`, `generics`, `members`, `nc-evaluate`, `nc-generic`, `nc-extensionmethods`: green
   live, nothing moved; `tests/test_diffing.py` 208 controls pass.

   *Tests.* `tests/lambda_inference.rs` +2 (the array rows in all three modes; the call rows
   under `onRequest`/`always` and bound-not-CS0411 under `never`), `tests/struct_lambda.rs` +1
   (the struct table in all three modes, the iterator rows under `onRequest`/`always`, the
   two refusals), and a binder unit test (`unify` over arrays and ranks). Each fails with its
   change switched off (checked: the array descent off -- CS0411 at the first row; the call
   typing off -- the first `Select` row; the copy reading off -- `d.Year` refused "has only as
   a value"; the operator fallback off -- `d > dates[0]` refused "not an expression this
   evaluator folds"). `tests/built_chains.rs`' decimal test asserted the `int?` refusal the
   merged lifted operators now answer (2, the runtime's); updated. `cargo test` **537** green
   (`--no-fail-fast`, warning-free) on the merge of this branch with the lifted operators and
   the throw presentation.

   **Built 2026-10-26 (linux-x64): the struct-copy follow-ups.** What the struct-lambda and
   decimal-parameter entries above left refused, in the order asked, and one wrong answer found
   on the way.

   *1. A decimal member of a copy.* `s.Price` (a decimal computed property of `Spot`) and
   `s.Fee` (a stored decimal field), new on the corpus's `Spot`, **already answered**: a stored
   decimal field of a copy is spelt by `copy_field` (`decimal_of`), a getter's decimal by
   `getter::interpret` (`decimal_of` again), both as the computed decimal the fold reads, so
   `spots.FindIndex(s => s.Price > 10)` is 1 and `spots.Sum(s => s.Price)` 27.5 in every mode
   with no change. **A wrong answer next to it, fixed** (`patterns.rs` `lambda_static`;
   `binder.rs` `declared_type_from`): a pattern whose operand is rooted at a lambda parameter
   had no static type -- `declared_type` declines a lambda's parameter -- so it stood in as the
   value's own type with the *open* reading an `object` operand gets, the constant kept its own
   type, and an `int` constant never matched a `decimal`: `spots.FindIndex(s => s.Price is > 10)`
   and `Array.FindIndex(prices, p => p is > 2)` answered **-1** (the runtime: 1), and
   `bigs`/`ratios` the same way with `long`/`double`. Now a parameter the delegate passed
   *unboxed* -- a struct copy, or a C# primitive the interpreter holds -- is of exactly that
   type (an `object` parameter would have been handed a box, which arrives as a live value),
   and a member chain from a copy or a live value is typed by its members' declarations, so the
   constant converts to the operand's type (§11.2.2) as the compiler converts it, CS0029
   included (`p is "x"`). A live parameter on its own, a `T?` and anything else stay unknown,
   as before.

   *2. An operator over a copy nested in another operator* (`fold.rs` `Leaves::operator`,
   `operand`; `mod.rs` `DebuggeeLeaves::operator`, `LambdaLeaves::operator`). `s > spots[0] &&
   s.X > 3` was "not an expression this evaluator folds", and `spots[1] > spots[0] &&
   spots[1].X > 3` on locals the Phase 1 catch-all: **the same cause** -- the fold hands an
   operator over a program type back, the whole expression goes back with it, and the binder's
   `user_operator`, which binds `s > spots[0]` at the root, does not bind `&&`, `||` or `?:`.
   Now the fold offers an operand that is itself an operator it handed back to its resolver,
   which binds it by `user_operator` exactly as at the root (§12.4.4) and hands the fold the
   primitive it answered; a throw is the whole expression's, a struct answer or a shape the
   binder does not take hands back as before, and the root of an expression is never offered
   (its caller binds it after the fold, as it always has). So `&&`, `||`, `!`, `?:` and `==`
   over a user operator's `bool` keep C#'s rules, short-circuit and CS0019 included (`spots[1] >
   spots[0] && 5`), in a lambda body (through the lambda scope) and over locals alike.

   *3. A lambda that answers a struct* (`mod.rs` `lambda_body_struct`; `memory.rs`
   `invoke_delegate`; `binder.rs` `struct_from_copy`). `spots.Select(s => s).First()` and
   `dates.Select(d => d).Last()` were refused by name. A body that is a parameter held as a
   copy now hands back the very `Value::Struct` the delegate was passed; a chain from one that
   comes to a struct (`d => d.Date`, `d => d.AddDays(1)`) hands back the copy the walk ends at,
   taken into the interpretation by `import`. Either is the value the delegate returns to the
   iterator the evaluation built -- nothing is written into the program -- and what the chain
   ends at is shown as a struct copy, read-only as the user decided for every copy (`{Linq.Spot}`,
   expandable; `{01/02/2026 00:00:00}`; a member of it is read from the copy, so
   `spots.Select(s => s).Last().Price` is 10.0). A `T?` (the lifted work's) and a decimal (the
   fold's) are not taken here. *Not built then:* a body that comes to a struct the program holds
   through a live parameter (`p => p.SomeStruct`), which `lambda_body_object` declined --
   **built 2026-10-26** ("Built 2026-10-26 ... a lambda through a null, and a struct through
   a live parameter", below).

   *4. A method of a computed primitive* (`binder.rs` `Receiver::Computed`, `CallThis::Computed`,
   `computed_receiver_type`, `run_call`). "only ToString() is answered on an int the evaluation
   computed" was the wall. The rules it was checked against: it is **not** a new intrinsic
   family (`eval::intrinsic`'s three, "and nothing else", are untouched), and **nothing is made
   or run in the program**. A method other than a parameterless `ToString()` (which keeps its
   intrinsic) of a number, `bool`, `char` or `decimal` the evaluation holds is now bound on its
   framework struct (`System.Int32`) by the binder's ordinary overload resolution, and its
   CoreLib body interpreted with the value as `this` -- the `&` a value type's own method takes,
   pinned, as a struct copy's receiver is; the value itself for a method `object` declares. So
   `n.CompareTo(5)`, `n.Equals(9)`, `n.GetHashCode()`, `7.Equals(7L)` (`Equals(object)`, false),
   `'a'.CompareTo('b')` are CoreLib's own answers. Where a body reaches a JIT placeholder it is
   refused by the placeholder's name, as anywhere: a decimal's `CompareTo`/`Equals` *inside a
   lambda body* reaches `Type.get_TypeHandle` (a top-level `2.5m.CompareTo(2.5m)` does not; not
   chased), `1.5.GetHashCode()` stops at "the size of 'double' is not known to the interpreter",
   and `n.ToString("D3")` at a string's field address; under `onRequest`/`always` those make the
   call in the program instead, as for any refused call.

   **A standing rule, decided by the user 2026-10-31 (question (h) of 2026-10-26)**:
   interpreting a framework struct's own methods on a computed primitive (`7.CompareTo(5)`,
   `n.Equals(9)` inside a lambda) is admitted under "never made in the program" -- the value is
   the evaluation's, the body is CoreLib's own IL, and nothing is made, run or written in the
   program, so it is the rule applied, not an exception to it. It is not provisional and needs
   no further decision per method; what it does *not* cover is unchanged: a body that reaches a
   JIT placeholder is refused by that placeholder's name (a decimal's `CompareTo` inside a
   lambda under `never`, `Type.get_TypeHandle`, stays refused -- the user's decision of the
   same day), and a new intrinsic family still needs its own decision. No code treated it as
   provisional (`binder.rs` `Receiver::Computed`/`CallThis::Computed`, checked 2026-10-31);
   this is a record, not a change.

   *Checked against the runtime.* Every answer was compiled with the .NET 10 SDK and run, on the
   corpus program's own locals (new: `Spot.Fee`, `Spot.Price`, and `spotIndexPriceOver10`,
   `spotsPriceSum`, `spotIndexPricePattern`, `spotIndexBeyondWide`, `spotsFirstCopy`,
   `datesLastCopy`, `numsComparedSum`) and a scratch program over the same values. In every
   mode: `spots.FindIndex(s => s.Price > 10)` 1, `(s => s.Fee > 1)` 2, `(s => s.Price + s.Fee >
   11)` 1, `spots.Exists(s => s.Price * 2 == 30)` true, `spots.Sum(s => s.Price)` 27.5,
   `spots.Max(s => s.Price)` 15.0; `spots.FindIndex(s => s.Price is > 10)` 1, `(s => s.Price is
   15)` 1, `(s => s.Fee is 1.75m)` 2, `(s => s.Price switch { > 10 => true, _ => false })` 1,
   `Array.FindIndex(prices, p => p is > 2)` 1, `(p => p is 10)` 2, `Array.FindIndex(bigs, b =>
   b is > 4 and < 6)` 1, `ratios.FindIndex(r => r is > 2)` 1; `spots.FindIndex(s => s > spots[0]
   && s.X > 3)` 1, `(s => s.X > 5 && s > spots[0])` 1, `(s => s > spots[1] || s.X > 5)` 1, `(s =>
   !(s > spots[0]))` 0, `(s => s > spots[0] ? s.Y == 7 : false)` 2, `dates.FindIndex(d => d >
   dates[0] && d.Month == 1)` 2, `dates.FindLastIndex(d => d < dates[0] || d.Year == 2026)` 2,
   `spots[1] > spots[0] && spots[1].X > 3` true, `spots[0] > spots[1] || spots[2] > spots[1]`
   true; `nums.FindIndex(n => n.CompareTo(5) > 0)` 2, `(n => n.Equals(9))` 2, `nums.Exists(n =>
   n.GetHashCode() == 7)` true, `7.CompareTo(5)` 1, `7.Equals(7L)` false, `true.CompareTo(false)`
   1, `'a'.CompareTo('b')` -1, `2.5m.GetHashCode()` 65561, `Array.FindIndex(bigs, b =>
   b.CompareTo(6L) > 0)` 0, `ratios.FindIndex(r => r.CompareTo(1.0) > 0)` 1. Under `onRequest`
   (REPL) and `always`: `spots.Select(s => s.Price).Sum()` 27.5, `spots.Select(s => s.Fee).Max()`
   1.75, `spots.Where(s => s.Fee > 0.25m).Sum(s => s.Price)` 12.5, `spots.Where(s => s >
   spots[0] && s.X < 5).Sum(s => s.Y)` 7, `spots.Select(s => s).First()` the Spot (1, 2),
   `.Last().Price` 10.0, `spots.Select(s => s).Count()` 3, `dates.Select(d => d).Last()`
   01/02/2026, `.Max()` the same, `dates.Select(d => d.AddDays(1)).First()` 03/10/2025,
   `nums.Select(n => n.CompareTo(5)).Sum()` 0, `nums.Select(n => n.Equals(5)).First()` true,
   `nums.Select(n => n.GetHashCode()).Sum()` 25.

   *Measured, difftest* (live, linux-x64, on the merge with the lifted/Nullable follow-ups and
   the throwing-getter work): `linq` gains 8 rows; 89 divergences in seven classes, all
   fingerprinted: netcoredbg's lambda parse (`Parameter not implemented!`), `gap` on netcoredbg,
   against sharpdbg (which answers all six, each the runtime's), against the always arm (the
   same six) and against the onRequest arm's three eager rows; netcoredbg's CS1525 at a C# 9
   relational pattern, `gap` on netcoredbg, once per pairing; the onRequest arm's three iterator
   rows offered at `CurrentManagedThreadId`, `expected` (the mode's contract), their
   `presentationHint` under the recorded note (entry `01188d841099c633`), `expected`; the
   breakpoint line re-opened by the longer statement (221/188), `expected`, once per hexdbg arm.
   `spots[1] > spots[0] && spots[1].X > 3` (locals) agrees across every arm. The previous
   breakpoint-line entries (205/176) are left stale, as earlier reorders left theirs.
   `basics`, `generics`, `nc-evaluate`, `nc-generic`, `nc-extensionmethods`,
   `nc-evalarraysindexers`: green live, nothing moved (the fold's operator offer and the
   computed receiver change no recorded row). `members`: one divergence untriaged, netcoredbg
   against sharpdbg on `raised.Getters.Loaded` -- not this change's: the recorded entry
   fingerprints sharpdbg's `DllNotFoundException` message, which spells the corpus's checkout
   path (the worktree that recorded it), so it re-opens in every other checkout; reported, not
   re-recorded here. `tests/test_diffing.py`: 208 controls pass.

   *Tests.* `tests/struct_lambda.rs` +4 (`a_decimal_member_of_a_copy_is_a_decimal_and_a_pattern_converts_to_it`,
   `an_operator_over_a_copy_nests_inside_logical_operators`, `a_lambda_answers_a_struct_as_the_copy_it_holds`,
   `a_method_of_a_computed_primitive_runs_its_corelib_body`; the tables above, all three modes
   where no iterator is built), one row of `a_struct_lambda_parameter_is_read_through_its_copy`
   (`spots.Select(s => s).Count()` now 3) and one of `tests/lambda_inference.rs`
   (`nums.Select(n => n.CompareTo(5)).Sum()` now 0) updated. Each fails with its change
   switched off (checked: the pattern typing off -- `s.Price is > 10` answers -1; the fold's
   operator offer off -- `s > spots[0] && s.X > 3` "not an expression this evaluator folds";
   the struct answer off -- `spots.Select(s => s).First()` refused by name; the computed
   receiver off -- `n.CompareTo(5)` "only ToString() is answered"). `cargo test --release --no-fail-fast` **545**
   (544 passed in the full run and `walked_views`' `positional_indexers_...` timed out waiting
   for its stop under two other agents' load and passed alone), warning-free, on the merge of
   this branch with the lifted/Nullable follow-ups and the throwing-getter work.

   **Built 2026-10-26 (linux-x64): a lambda through a null, and a struct through a live
   parameter** (`mod.rs` `lambda_body_object`, `LambdaLive`; `memory.rs` `invoke_delegate`;
   `binder.rs` `struct_from_live`). The two lambda-the-expression-wrote cases the entries
   above left refused, each now answered as the program answers it. Nothing is made, run or
   written in the program for either beyond what the mode already makes (a `Select`'s
   iterator still needs `CurrentManagedThreadId`, so those rows are `onRequest`/`always`).

   *1. A body that is a member chain through a null* (`t => t.Next.Next` where `t.Next` is
   null; `p => p.Home.City` where `p.Home` is). C# throws `NullReferenceException` where the
   delegate is invoked. **The cause was not the throw**: a chain that reads through a null
   already raised the program's throw on the fold's walk (`leaf_failed`, `delegate_threw`),
   so `roamers.FindIndex(p => p.Home.City == "Lima")` and `roamers.Select(p =>
   p.Home.City).Last()` were typed throws before this change. What kept the object-chain case
   a refusal was the **null answer beside it**: `lambda_body_object` declined a chain that came
   to a null, the fold then refused it ("'t.Next.Next' is a 'Linq.Trip', and a lambda's body
   is evaluated only when it comes to a C# primitive"), and an operator that meets that element
   before the one that throws -- `ConvertAll` from the first element, `Select(...).First()`,
   and `Select(...).Last()`, which met it first here -- stopped at the refusal and never reached
   the throw. Now a chain from a live parameter that comes to a null of a class type other than
   `string` (a `string` stays the fold's) answers that null, `Value::Obj(NULL)`, as the
   program's delegate returns it; and a throw on the walk is returned as the throw it is, so
   `invoke_delegate` raises it through `delegate_threw` without walking the chain a second
   time (the fold's walk would raise the same throw; this is the shortcut, not the fix). So
   `trips.ConvertAll(t => t.Next.Next).Count` is the program's `NullReferenceException` in
   every mode, `trips.Select(t => t.Next.Next).First()` is `null`. **A null answer's `type`**
   reads `object`, as a call's null result already does (`people.Find(p => p.Age > 100)`
   reads the same): a null the interpreter returns carries no type, where C#'s static type is
   `Linq.Trip`. Recorded, not changed here (Visual Studio would show the declared type) --
   **changed 2026-10-31** ("Built 2026-10-31 ... the `T?` family", item 5).

   *2. A struct the program holds, reached through a live parameter* (`t => t.Start`, a
   `DateTime` field of a class element). `lambda_body_object` declined any value type, and the
   fold refused it ("'t.Start' is a 'System.DateTime', and a lambda's body is evaluated only
   when it comes to a C# primitive"). Now a chain of members and literal indexes from a live
   parameter that ends at a struct the program holds -- not a `T?` (the lifted reading's), a
   decimal or an enum (the fold's) -- answers a copy of it, `DebuggeeMemory::to_stack`: the
   struct's fields read once into the interpretation (§8 question 1's copy), which is the value
   the delegate returns to the iterator the evaluation built. **Read-only, as the user decided
   for every copy**: nothing is written back, the answer is shown as a struct copy
   (`{06/01/2025 00:00:00}`, expandable, a write into it refused), and the program's
   `trips[0].Start` reads what it did. A getter on the way that computes a struct (`t =>
   t.Start.Date`) hands back the copy the walk came to (`Error::Copy`), taken back by `import`
   as `d => d.Date` on a copy parameter is; a **call** on the way (`t => t.Start.AddDays(1)`)
   is the binder's walk from the live root (`struct_from_live`), **typed first by the
   declarations it binds to, never by running it** (`declared_chain_type`), so only a body
   whose declared type is a non-primitive struct is walked there and anything else
   (`p.IsOlderThan(30)`, `t.Start.AddDays(1).Year`) is walked once, by the fold, as before.
   A throw on that walk (`t => t.Next.Start.AddDays(1)` where `t.Next` is null) is the throw.
   *Not done:* a delegate whose declared return is `object` (`trips.Select<Linq.Trip,
   object>(t => t.Start).First()`, written with explicit type arguments) would box the struct;
   the copy goes back unboxed, so the value is right (`{06/01/2025 00:00:00}`) and the row's
   type reads `System.DateTime` where Visual Studio's would read `object {System.DateTime}` --
   the same as the copy-parameter path (`spots.Select<Linq.Spot, object>(s => s)`) already
   reads. Probed, not changed.

   *Checked against the runtime.* The corpus program (`difftest/corpus/Linq`, appended:
   `roamers`, a `List<Person>` whose second element has no `Home`; `trips`, a `List<Trip>` of a
   new class with a `DateTime` field and a `Next` link, the second's `Next` null; and the
   answers `roamersIndexLima`, `roamersFirstCity`, `roamersLastCity`, `tripsNextNextLast`,
   `tripsFirstStart`, `tripsLastStart`, `tripsConvertedNext`, `tripsFirstNextDay`) and a scratch
   program over the same values, .NET 10.0.13. `NullReferenceException` from
   `roamers.FindIndex(p => p.Home.City == "Lima")`, `roamers.Exists(...)` (the same body),
   `roamers.Select(p => p.Home.City).Last()`, `trips.Select(t => t.Next.Next).Last()`, `(t =>
   t.Next.Name).Last()`, `(t => t.Next.Start).Last()`, `(t => t.Next.Start.AddDays(1)).Last()`,
   `trips.ConvertAll(t => t.Next.Next).Count`, `roamers.ConvertAll(p => p.Home.City).Count`,
   `trips.FindIndex(t => t.Next.Next.Name == "x")`; `roamers.Select(p => p.Home.City).First()`
   "Rome"; `roamers.Select(p => p.Home).Last()` and `trips.Select(t => t.Next.Next).First()`
   null. `trips.Select(t => t.Start).First()` 06/01/2025, `.Last()` 02/14/2026, `.First().Year`
   2025, `.Last().Month` 2, `.Count()` 2, `.Max()` 02/14/2026; `(t => (t.Start)).First()`
   06/01/2025; `(t => t.Next.Start).First()` 02/14/2026; `(t => t.Start.Date).Last()`
   02/14/2026; `(t => t.Start.AddDays(1)).First()` 06/02/2025 and its `.Day` 2; `trips.Max(t =>
   t.Start)` 02/14/2026; `trips.ConvertAll(t => t.Start)[1]` 02/14/2026 (in every mode; under
   `never` shown `{System.DateTime}`, no `ToString()` made, its `.Year` 2026). `trips.Max(t =>
   t.Start)` under `never` stops at `Comparer<DateTime>.Default`'s unloaded static, as any
   `Comparer<T>` read does there.

   *Measured, difftest* (live, linux-x64): `linq` gains 7 rows; 97 divergences in six classes,
   all fingerprinted, the live run green: netcoredbg's lambda parse, `gap` on netcoredbg --
   against sharpdbg (which answers all seven, each the runtime's: `error: Evaluation threw
   System.NullReferenceException` and the three dates), against the always arm (the same seven)
   and against the onRequest arm's two eager throw rows (`FindIndex`, `ConvertAll`); the
   onRequest arm's five iterator rows offered at `CurrentManagedThreadId`, `expected`, with their
   `presentationHint` `{"lazy": true}` under the recorded note (entry `01188d841099c633`),
   `expected`; the breakpoint line re-opened by the longer statement (242/205), `expected`, once
   per hexdbg arm. The corpus's throwing answers take their source as an argument (a
   `Thrown<T>` overload) rather than capturing it: a captured local is hoisted into the closure
   ahead of the recorded locals and moved those after it two places in the first capture; as
   ordinary locals the two new lists come after the 50 the capture keeps, and no recorded path
   moved. The previous breakpoint-line entries (221/188) are left stale, as earlier reorders
   left theirs. `basics`: green live, nothing moved. `members`: one divergence untriaged,
   netcoredbg against sharpdbg on `raised.Getters.Loaded` -- not this change's: sharpdbg's
   `DllNotFoundException` message lists the probed directories, one of them the corpus's own
   `bin` under the checkout, and the recorded entry spells the main checkout's path
   (`/home/user/hexdbg/difftest/...`), so it re-opens in a worktree; the `.so`/`.dylib` path
   fold (`9003145`) covers the file names, not that directory. Reported, not re-recorded here.
   `tests/test_diffing.py`: 209 controls pass.

   *Tests.* `built_chains::a_lambda_body_through_a_null_is_answered_as_a_throw` (every mode
   for `FindIndex`/`Exists`/`ConvertAll`, the `Select` rows under `onRequest`/`always`, and the
   two `null` answers) and `struct_lambda::a_lambda_answers_a_struct_the_program_holds_through_a_live_parameter`
   (the table above under `onRequest`/`always`, `ConvertAll` under `never`, the write into the
   copy refused and `trips[0].Start` unchanged). Each fails with its change switched off
   (checked: the null answer off -- `trips.ConvertAll(t => t.Next.Next).Count` refused "is a
   'Linq.Trip'" under `never`; the live-struct answer off -- `trips.ConvertAll(t =>
   t.Start)[1]` no longer answers, and the null test's `trips.Select(t =>
   t.Next.Start).Last()` is refused "'t.Next.Start' is a 'System.DateTime'" before its throw is
   reached; the computed-copy
   answer off -- `trips.Select(t => t.Start.Date).Last()` refused). The throw shortcut off
   changes no answer (the fold raises the same throw), as said above. `cargo test --release
   --no-fail-fast` **547** green in the full run (none failed, warning-free), on this branch
   (`196f68b` and these commits).

   **Built 2026-10-31 (linux-x64, an agent worktree): the `T?` family.** NEXT.md's item 4, the
   nullable things still refused by name, in the order asked, and two wrong answers found on
   the way. **Nothing is made or run in the program for any of it**: a `T?` the evaluation
   computed becomes a `Nullable<T>` struct copy built in an interpretation of its own
   (`DebuggeeMemory::nullable_value`, the 2026-10-26 argument path), read-only as the user
   decided for every copy, and `Nullable<T>`'s own methods are CoreLib's bodies interpreted
   against it (question (h)'s standing practice, not widened). No JIT placeholder is crossed.
   Every value and sentence below was compiled and run with the .NET 10 SDK (10.0.402, runtime
   10.0.13) on a scratch program over the corpus locals (`someInt` 7, `noneInt` null, `maybes`
   `{4, null, 8}`, `people`, `trips`, `roamers`, `words`).

   *1. A lambda that returns a `T?`* (`binder.rs` `lambda_parameters`, `lambda_body_type_lifted`,
   `lifted_return_mismatch`; `memory.rs` `LambdaBinding::returns`, `invoke_delegate`; `mod.rs`
   `evaluate_lambda_body`). Three causes. (i) *Typing*: a lambda's `int?` parameter named no
   type (`named_type_of("int?")`), so output inference never typed the body and
   `maybes.Select(m => m + 1)` was CS0411, `Max(m => m + 1)` ambiguous among ten overloads. Now
   the parameter is the `Nullable<int>` it is (`inferred_type_of`), typed by its declarations
   (`m.Value` an `int`, `m.ToString()` a `string`), and the body's typer knows a `T?` operand
   (`lambda_body_type_lifted`, by typing and never by running, as before): the lifted rules the
   fold applies to values (§12.4.8 arithmetic/bitwise/unary `T?`, comparisons `bool`; §12.15
   `??`'s `A0`/`A`/`B`; §12.18 with a `T?` branch; a cast to `U?` a `U?`, to `U` a `U`), and a
   call or member inside an operator typed by its declaration (`m.GetValueOrDefault() + 1`).
   Betterness then picks `Func<int?, int?>` by identity. (ii) *The delegate's return*: the
   binding now carries what the delegate returns (read off its `Invoke` once inference fixed it),
   and a body answering a `T`, a `T?` or `null` to a `U?` return goes back as the `Nullable<U>`
   the caller's IL reads, the value converted to `U` (§10.6.1). (iii) *A return that does not
   take it*: a body typed `T?` for a delegate returning `bool` (`maybes.Where(m => m)`,
   `Array.FindIndex(maybes, m => m + 1)`) is the compiler's CS0029, a numeric target CS0266,
   asked at bind time of the types. *Not built, refused by name*: a `T?` answer to a delegate
   returning `object` or an interface (`Select<int?, object>(m => m)`): the interpreter's box is
   not reachable from `invoke_delegate`, as recorded for a struct (2026-10-26).
   `maybes.Select(m => m + 1).Sum()` 14 `int?`, `.First()` 5, `.Last()` 9, `Select(m => m *
   2).Max()` 16, `Select(m => m).Count()` 3, `.ElementAt(1)` null `int?`, `Select(m => -m).Min()`
   -8, `Select(m => m == null ? 0 : m).Sum()` 12 `int?`, `Select(m => (long?)m).Sum()` 12
   `long?`, `Select(m => m + 1.5).Sum()` 15 `double?`, `Select(m => m ?? -1).Sum()` 11 `int`,
   `maybes.Max(m => m + 1)` 9, `Sum(m => m * 2)` 24, `Max(m => m.HasValue ? m : -1)` 8,
   `Array.ConvertAll(maybes, m => m + 1)[2]` 9, `[1]` null, `ConvertAll(maybes, m => (long?)m *
   2)[2]` 16 `long?`; CS0029 for the two above.

   *2. Members of a lambda's `T?` parameter* (`memory.rs` `lambda_arg`; `mod.rs`
   `LambdaLeaves::leaf`). The parameter keeps the `Nullable<T>` copy it was passed beside its
   lifted reading, and any member but the three answered from the value -- `m.ToString()`,
   `m.Equals(4)`, `m.GetHashCode()`, `m.Value.CompareTo(5)`, `m.GetValueOrDefault().ToString()`
   -- is the copy's walk (`binder::evaluate_as_value_from_copy`), `Nullable<T>`'s own body
   interpreted, a throw raised where the delegate was invoked. The pattern typer and the struct
   answer keep away from that copy (a `T?` stays the lifted reading's). **A wrong answer next to
   it, fixed** (`fold.rs`): a guard's skipped side that *threw* was taken as the answer --
   `m.HasValue && m.Value.CompareTo(5) > 0` threw where C# answers 2 -- because the fold's
   short-circuit passed over a primitive's evaluation failure and not a leaf's typed throw; and
   a `?:` folded both branches and threw from the one not taken (`m.HasValue ? m.Value : 0`). A
   branch or right side that failed *at evaluation* (a throw, a runtime error with no compiler
   code) is now skipped as C# skips it, by the approximation `Unassigned` already used.
   `Array.FindIndex(maybes, m => m.ToString() == "")` 1, `== "8"` 2, `m.Equals(8)` 2,
   `m.Equals(null)` 1, `m.GetHashCode() == 0` 1, `m.HasValue && m.Value.CompareTo(5) > 0` 2, `!
   m.HasValue || ...` 1, `m.Value.CompareTo(5) > 0` InvalidOperationException;
   `maybes.Where(m => m.ToString() == "8").Count()` 1, `Where(m => m.Equals(4))` 1, `Select(m =>
   m.GetHashCode()).Sum()` 12, `Select(m => m.ToString()).ElementAt(1)` `""`, `Select(m =>
   m.Value.ToString()).First()` "4", `Select(m => m.HasValue ? m.Value : 0).Sum()` 12, `?
   m.Value.CompareTo(5) : 9` 9.

   *3. A cast to `T?`, or a lifted operator, with a member after it* (`binder.rs` `Root::Folded`,
   `folded_carried`, `lifted_copy`; `getter.rs` `copy_member`). `((int?)5).HasValue` was refused
   as a cast to a value type, `(someInt + 1).Value` the Phase 1 catch-all (no chain shape had an
   operator at its root). A parenthesised operator, conditional, `??` or cast to a primitive or
   its `T?`, with a member after it, is now a chain root the fold computes -- under the lambda
   scope, so `(m + 1).HasValue` in a body sees `m` -- and the chain walks on from what it
   answered: a `T?` as the `Nullable<T>` copy, so its members are `Nullable<T>`'s; anything else
   as the computed value (`(1 + 2).ToString()` "3", `((long)someInt).ToString()` "7" fall out of
   it). A `T?` a null-conditional answered (`(child?.i_child).HasValue`) is walked into the same
   way. A copy's `HasValue` and `Value` are its fields, as CoreLib's getters read them, and
   `Value` with none is the runtime's InvalidOperationException (interpreting `get_Value` reached
   `ThrowHelper`'s resource lookup, an unloaded static). **A wrong answer next to it, fixed**
   (`values.rs` `member`): `noneInt.Value` read the `value` field and answered **0**; the
   getter throws, and the member walk now raises that throw (a throw from the member walk is no
   longer a cue to try a getter). `noneInt.Value` and `noneInt.Value.ToString()` throw;
   `((int?)5).HasValue` true, `.Value` 5, `((long?)someInt).Value` 7 `long`, `((int?)null).Value`
   throws, `((long?)noneInt).GetValueOrDefault()` 0 `long`, `((int?)5).ToString()` "5",
   `((int?)null).ToString()` "", `.GetHashCode()` 5, `.Equals(5)` true, `((int?)null).Equals(null)`
   true, `((decimal?)someInt).Value` 7, `(someInt + 1).Value` 8, `(noneInt + 1).HasValue` false,
   `(noneInt + 1).ToString()` "", `(someInt + 1).Value.CompareTo(5)` 1, `(noneInt ?? 3).CompareTo(2)`
   1, `(-someInt).Value` -7.

   *4. Boxing a `T?`* (§10.2.9; `binder.rs` `nullable_held`, `to_stack_boxed`, `typed_arg`,
   `boxing_targets`, `cast_to`, `conversion_exists`). C# boxes what a `T?` holds: a null, or its
   `T` -- never the `Nullable<T>` struct (ECMA-335 III.4.1). Four places. A computed `T?`
   argument to `object` or an interface was refused by name; it now reaches what `T` boxes to,
   and the box made at the call is the `T`'s (or a null). **A wrong answer, fixed**: a
   `Nullable<T>` the program holds passed to `object` was boxed as the struct, so
   `object.Equals(noneInt, null)` and `object.ReferenceEquals(noneInt, null)` answered **false**
   (C#: true); it now goes the same way. A cast of one (`(object)someInt`) was refused as a
   struct's box and is now the computed `T?`'s cast (`(object)(someInt + 1)` already was): 7
   `int`, or null `object`; a `Nullable<T>` copy a call returned likewise. And a cast to an
   interface (`(IComparable)someInt`) was CS0030: `S?` converts to a reference type exactly where
   `S` boxes to it. `object.Equals(someInt, 7)` true, `(noneInt, null)` true,
   `ReferenceEquals(noneInt, null)` true, `(someInt, null)` false, `Equals(someInt + 1, 8)` true,
   `ReferenceEquals(noneInt + 1, null)` true, `Equals((long?)someInt, 7L)` true, `(..., 7)`
   false; `(IComparable)noneInt` null; inside a lambda `maybes.Where(m => object.Equals(m,
   8)).Count()` 1, `ReferenceEquals(m, null)` 1. *Not built*: boxing a `T?` as a lambda's
   answer (item 1).

   *5. A null answer's `type`* (`binder.rs` `returned`, `as_value`; `fold.rs` the cast arm). The
   question was what the oracles say, so the rows went into difftest first: sharpdbg types
   `trips.Select(t => t.Next.Next).First()`'s null `Linq.Trip`, the declared type, and
   `people.Find(p => p.Age > 100)`'s `System.__Canon` -- the shared generic's canonical type,
   a sharpdbg defect; netcoredbg evaluates no lambda. Visual Studio shows the declared type. So a
   null reference an interpreted call returns is now a null of the type the signature declares
   (`Carried::Typed`): `Linq.Person`, `Linq.Trip`, `Linq.Address`, `string` (`object` stays
   itself). It is still a null to `==` (`as_value` reads a typed null of a class as null, as it
   read a `string`'s), a member after it is the program's NullReferenceException (it was a
   refusal about a computed value), and as an argument it binds by its static type, as C# binds
   it. `(string)null` is a null `string` (it read `object`; concatenation over it is `""`).
   `people.Find(p => p.Age > 100)` null `Linq.Person`, `== null` true, `.Name`
   NullReferenceException; `trips.Select(t => t.Next.Next).First()` null `Linq.Trip`;
   `roamers.Select(p => p.Home).Last()` null `Linq.Address`; `words.FirstOrDefault(w => w.Length
   > 50)` null `string`, `?? "none"` "none".

   *Still refused, each by name:* a `T?` answered to a delegate's `object` return (item 1);
   `OrderBy(..)` then an aggregate (question (d)) and a decimal `CompareTo` in a lambda under
   `never` (`Type.get_TypeHandle`), both outside this family and untouched; `p.Home != null` in a
   lambda over a live parameter ("'p.Home' is a 'Linq.Address', and a lambda's body is evaluated
   only when it comes to a C# primitive"), found while checking the short-circuit fix and not
   this family's (**built 2026-10-31**, "An object compared with `null`", below).

   *Measured, difftest* (live, linux-x64): `generics` +12 rows and `linq` +11, appended to the
   `evaluate` lists (no corpus change, no breakpoint moved). sharpdbg agrees with every hexdbg
   value but three, each sharpdbg's: `object.Equals(noneInt, null)` false (it boxes the struct,
   the defect fixed here), `(object)someInt`/`(object)noneInt`/`(IComparable)someInt` typed
   `int?` where hexdbg reads the box's `int` (as for `(object)5`) or the static `object`, and
   `(string)null` typed `object`; and `people.Find`'s `System.__Canon`. Classes, all
   fingerprinted (difftest/README.md, "The `T?` family"): netcoredbg's `NullableType not
   implemented!` (casts to `T?` with a member), `CastExpression not implemented!` (`(object)`,
   `(IComparable)`, `(string)null`), its CS0019 over `int?` and `int`, `noneInt.Value` "does not
   exist", `error: 0xADDR` on `object.Equals` with a `T?` (one entry under the sharpdbg pairing
   for its own wrong `false`, gap on both), the lambda parse per pairing (sharpdbg, always, the
   onRequest arm's five eager rows), all `gap on netcoredbg`; the onRequest arm's five iterator
   rows offered at `CurrentManagedThreadId`, `expected` (the mode's contract), their other
   fields under the same verdict; `maybes.Where(m => m)` (CS0029 on hexdbg, Roslyn's two
   sentences on sharpdbg), `gap on netcoredbg`.

   *Tests.* `tests/nullable_members.rs` (new, five tests): a member of a computed `T?` (32 rows,
   `never` and `always`; 5 null-conditional rows on `nc-evaluate`'s corpus), boxing (14 rows, both modes), a `T?` parameter's members (10 rows under
   `never`/`always`, 10 iterator rows under `onRequest`/`always`), a lambda returning a `T?` (8
   and 12), a null answer's type (6 in both modes, 5 iterator rows under `always`); binder unit
   tests for the `Root::Folded` shape (one updated: `((int)x).ToString()` is now a chain). Each
   row was observed failing on the build before the change it pins (the refusals and the two
   wrong answers quoted above, and `m.HasValue && m.Value.CompareTo(5) > 0` throwing on the
   build with every change but the fold's).

   **Built 2026-10-31 (linux-x64, an agent worktree): an object compared with `null`.**
   `roamers.FindIndex(p => p.Home != null && p.Home.City == "Lima")` was refused: the fold
   cannot hold an object, so its leaf for `p.Home` refused it outright and the `!=` was never
   bound -- and at the frame, any operator with a `null` operand handed the whole expression
   back (`operand_type` had no rule for the literal), so `testClass == null` was the Phase 1
   catch-all. C#'s rule (§12.4.5, §12.12.7): the candidate operators are the operand types'
   own user-defined ones -- the `null` literal contributes none, and converts to any reference
   type -- and only where none applies the predefined reference equality, which needs both
   operands references or `null`. Now:
   - **The binder** (`user_operator`): for `==`/`!=` where both operands are references or
     null and one is null (`null_comparison`: the literal, a typed null of a class, a
     reference the program holds read from its slot -- a null one keeps its slot's type, a
     box asks no operators), the candidates are the references' types' `op_Equality` /
     `op_Inequality`; one that applies is called with the null, as C# calls it
     (`TestOperators1`'s `operator ==` reads `d2.data` through it, so `testClass == null`,
     `testClass != null` and `null == testClass` are the program's NullReferenceException, a
     scratch program on .NET 10.0.13); with none, reference equality answers -- equal exactly
     when both are null (`reference_equality`). Two non-null references are not compared
     (identity is not built) and keep their path.
   - **The lambda's leaves** (`LambdaLeaves`): a leaf that comes to an object the program
     holds -- the parameter itself, or a member chain from it -- hands back (`NotPrimitive`)
     rather than refusing, so the fold offers the operator around it to the binder
     (`Leaves::operator`), as an operator over two locals is; its refusal sentence is kept and
     is still the answer where nothing takes the operator (`p => p.Home`, `p.Home == p.Home`).
     A pattern's leaves keep refusing (`objects: false`).
   Answers, each the program's (a scratch program over the same `roamers`): `p.Home != null &&
   p.Home.City == "Lima"` -1, `... "Rome"` 0, `p.Home == null` 1, `null == p.Home` 1,
   `Exists(p => p.Home != null && p.Home.City == "Rome")` true, `p != null` 0, `Exists(p => p ==
   null)` false, `(p.Home == null ? 1 : 0) == 1` 1; at the frame `roamers[1].Home == null` true.
   Tests: `built_chains::a_lambda_parameter_s_object_compares_with_null` (`never`, `always`),
   `operators::comparisons_parentheses_and_operands` (the three `testClass` spellings, which
   asserted the catch-all); each fails with the change off.

## 9. Kick-off checklist, 2026-09-11

1. ~~Break the 2,517 down by expression kind; pick M2–M4's order from the counts and write
   it into §5.~~ **Done 2026-09-12** (Windows), as `difftest/tools/survey_evaluator_gaps.py`
   rather than a one-off pass, because the numbers move after every milestone. §5 carries
   the table; the order is unchanged and one of its sentences was measured wrong. It reads
   the engine's live answers out of the capture archive (`--captures`, now
   `captures-win-x64`), not the notes, which is also how it found 56 stale entries. **The
   numbers are only as current as that archive**: re-dump before re-surveying, or the
   survey reports a backlog the last milestone already closed, which is what happened on
   2026-09-13.
2. ~~Answer §8 in this file.~~ **Done 2026-09-12**: all seven, in place, with the evidence
   each was decided on. Question 4 was answered *wrongly* the first time and the upstream
   reply to netcoredbg#239 is what corrected it.
3. ~~M0: create `crates/csharp-expr` and `crates/cil` with their public types and the trait;
   the arena `Memory`; `tools/roslyn-oracle/` and the parser corpus. Suite untouched, green.~~
   **Done 2026-09-12.** What landed:
   * **`crates/csharp-expr`** — `Span`, `Token`/`TokenKind`/`Keyword`, the AST
     (`Expr`, `ExprKind`, `TypeRef`, `Literal`, the operators), `Diagnostic`, and a complete
     **lexer**: literals with their suffixes kept as written, verbatim and interpolated
     strings, `?.` / `?[` / `??`, the pseudo-variables, non-ASCII identifiers, and total
     behaviour — it never panics, never hangs, and reports rather than stopping, because a
     half-typed watch expression is the normal case in a debugger.
   * **`crates/cil`** — `Memory` (reads, writes, bodies, token resolution, `call_out`,
     `invoke_delegate`), the CLR stack types, the opcode decoder, the interpreter loop with
     loads/stores, fields, statics, array length and indexing, arithmetic, comparisons,
     branches and conversions, and `Budget`. Plus `Arena`, an in-process `Memory` whose
     `call_outs` a test can assert is *empty* — which is how "this needed no func-eval"
     becomes a test rather than a claim.
   * **`tools/roslyn-oracle`** — `SyntaxFactory.ParseExpression` to JSON Lines, spans
     converted to UTF-8 byte offsets so the Rust side never has to think about UTF-16.
   * **The corpus** — `difftest/tools/harvest_expressions.py` collects every expression the
     suite asks (1,222: 1,058 `evaluate`, 181 `set`, 3 conditions) into
     `crates/csharp-expr/tests/corpus/expressions.txt`, and the oracle's reading of all of
     them is committed beside it so the test runs without a .NET SDK. Roslyn refuses exactly
     three (`array1[]`, `multi_array2[]`, `multi_array2[,]`, all CS0443), and a test pins
     that number so a fourth has to be looked at.
   * `cargo test`: **96**, from 47. difftest untouched.
4. Only then fan out, per §6.
