# Unfinished: the bugs the decisions' slice found (2026-10-20)

Saved from an agent worktree that was stopped before it finished, so the work survives the
cloud container. **Not verified, not applied.** Delete this folder once it is applied or
abandoned.

- `0001-engine-fixes-committed.patch` -- the agent's committed engine fix (`bfb37b0` in its
  worktree, on top of `f075b7f`): the wrong `RuntimeMethodInfo.IsCollectible` answer (the
  override walk read `mdFinal` 0x0020 as `mdNewSlot` 0x0100, so a sealed override was skipped
  and the base body ran), a listing's base-class getter run without dispatch, an entry with no
  IL misreported as "ran past the end of the method body", a value type named by a
  TypeDef/TypeRef resolved as a class (an enum array read as references), `constrained.` on a
  struct, and `DateTime.MaxValue` under `always`. cil +3 tests, `tests/funceval_dispatch.rs` +8,
  each said by the agent to fail before. Apply with `git am`.
- `0002-triage-and-docs-uncommitted.patch` -- its uncommitted triage (seven adjudication
  files) and `hexdbg/EVALUATOR.md` notes, **in progress**: its whole-suite run was cut off.
  Apply with `git apply` after 0001, then re-run everything before keeping any of it.

To resume: apply both, `cargo build --release && cargo test --release` (317 before these
fixes), `python3 tests/test_diffing.py`, the whole difftest suite, vscode-smoke; triage what
moves per class; then commit and remove this folder.
