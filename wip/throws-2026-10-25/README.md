# A throw answered as a throw -- stopped before merge (2026-10-25)

EVALUATOR.md §8 question 4's rule, built but **not merged and not re-verified**: an expression
that throws (an invalid cast, a null dereference, a division by zero, a call made in the program
that threw) is answered as vsdbg answers it -- `success: true`, the result
`'<expr>' threw an exception of type 'X'`, the exception's type, `presentationHint.attributes:
["failedEvaluation"]`, and for a call made in the program the exception object behind
`variablesReference` -- instead of the refusal shape (`success: false`). An offer under
`onRequest` stays an offer; a throw through a doubted static is offered too.

`throws.patch` is the agent's whole change against **`0de19df`**, the last working-branch commit
its branch had merged (its branch was `64f5cea`; the three commits inside it are `d249c41`,
`b5e32cf`, `44495b2`). The session was stopped by the user while the agent was re-verifying, so:

- **What was verified, on the agent's original base (`02ecfc5`, an old default branch -- the
  agent's worktree started there by mistake):** its own `cargo test` (321 then), the new DAP test
  `hexdbg/crates/hexdbg/tests/throws.rs` failing against the old binary, vscode-smoke 105/105, and
  `basics`, `comparer`, `linq`, `gates`, `nc-evaluate`, `nc-evalarraysindexers`, `nc-generic`
  green after triage.
- **What was not:** anything after merging the working branch (the merge resolutions in
  `eval/`, `walked::threw` made a typed throw, the walked views' throw rows). Its prune of 187
  stale adjudications was judged against the old captures and was being redone when it stopped;
  treat every adjudication change in the patch as unreviewed.

## Taking it

```
git checkout -b throws 0de19df
git apply wip/throws-2026-10-25/throws.patch     # applies cleanly here
git commit -am "A throw is answered as a throw (from wip/throws-2026-10-25)"
git checkout ccr-5f45fa7f-cxdpzh && git merge throws   # conflicts: eval/mod.rs, difftest/README.md
```

Then the whole verification again: `cargo build --release`, `cargo test --release`, `throws.rs`,
every evaluator scenario (the throw rows re-open by design -- triage them per class), and
vscode-smoke. The agent's open questions, for the user: should a breakpoint condition that
*throws* behave differently from one that cannot be evaluated (the record is silent; behaviour
kept)? Under `never`, a throw through `Type.field.Call()` on a static whose initializer has not
run is presented as a throw (`binder::through_type` drops the root's uninitialised note). Should
difftest record `presentationHint` (it would re-open many rows)? And a `switch` with no matching
arm (patterns, merged since) still answers `SwitchExpressionException`'s sentence as a message.
