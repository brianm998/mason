# 2575: Predict conflicts by a cached trial merge

Status: accepted (#2822)

Landing learned that two tasks conflict only by merging them in a batch, so the first batch holding both paid for a resolver session. We now try each pair of waiting heads, and each head against the base tip, with `git merge-tree --write-tree --name-only` in the background and keep the pair apart when the files left after dropping known-resolver paths are not empty.

- Results are cached by `(head_a, head_b, base_tip)` in the store, so a restart or a moved task does not redo the others.
- Forming never waits for a trial: an unknown pair is "no prediction". This keeps the forming path as fast as before.
- Resolver files are dropped by their `[resolve]`/`json_union` globs, not by running the resolver, so a prediction can miss a conflict the resolver would fail on (it is then found at assembly, as before) and never invents one for a handled file.
- `[plan] predict_jobs` bounds the git processes (default 4; 0 turns it off).
- Pairs carry to a moved base unless the base change touched either task's files; a task against the base is always retried.
