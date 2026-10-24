# Held for the user's decision: two more JIT placeholders answered (2026-10-24)

Built by an agent overnight (branch `worktree-agent-ae77e53de3e4e44c2`, commit `5dc7572` on
`361f734`), verified there (`cargo test` 356, `linq` triaged and green live), and **not merged**:
it admits two more JIT placeholders, and EVALUATOR.md records the user's decision of
2026-09-24 as "two are admitted, the rest stay refused".

What it does: `MemoryMarshal.GetArrayDataReference<T>(T[])` answered as the pointer `ldelema`
at index 0 makes (null array: NullReferenceException), and `Unsafe.Add<T>(ref T, n)` answered
only for an element pointer moved by whole elements, or any pointer moved by zero; reads past
an array's end refused by name. The agent's argument: both fall inside the decision's own
stated line ("a question about a value the interpreter already holds in its own
representation"), not outside it. Effect, measured: under `always`, `nums.Any/All/Count/First`
with a lambda answer sharpdbg's values (true, true, 3, 5); `people.FindIndex(p => p.Initial ==
'C')` answers 2 under `onRequest`/`never` with no call (`String.get_Chars` is `Add(ref
_firstChar, 0)`); `toSort.Sort` moves to the catch-rule wall.

To take it: `git am wip/spans-2026-10-24/0001-*.patch`, then `cargo build --release && cargo
test --release`, the `linq` scenario live, and the whole suite. To leave it: delete this folder.
