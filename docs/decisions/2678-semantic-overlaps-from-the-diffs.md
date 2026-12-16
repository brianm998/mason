# 2678: find semantic overlaps from the diffs before batching

Status: needs the owner's approval (`crates/landing/**` and `crates/daemon/src/landing.rs` are
protected).

**Decision.**

1. *A light parse of the diff.* `mason_landing::semantic` reads `git diff -U100000 tip...head`
   (`.rs` and `.proto` only) and finds, per hunk: structs that gained or lost fields, functions
   whose parameter list changed, calls and struct literals on added lines, and proto field
   numbers added to a message. Old and new text of each hunk are parsed and compared.
2. *Three overlaps.* (a) a struct's fields change while a literal or exhaustive destructure of
   it (no `..`) lacks the new field or names a removed one; (b) a function's parameters change
   while another task adds a call to it; (c) two tasks add the same number to one proto message.
3. *Against the base.* The conflict-prediction worker (#2822) trial-merges each head with the
   tip (`merge-tree --write-tree`), greps that tree for the changed structs and scans the
   sites. A task with a broken site is sent back at once as a conflict (not a red round), with
   the struct, the field and `path:line`, before any batch tries it.
4. *Between waiting tasks.* Findings of (a), (b) and (c) are kept as pairs and count as
   predicted conflicts: the two tasks are kept out of one batch.
5. The findings are kept on the project's prediction state (`Predict::semantic_base`,
   `semantic_pairs`) for the views (#2826) and for blame by cause (#2821).

**Not done / limits.** The footprint (`plan::Footprint`) is not extended: the symbols live
beside it, not in it, so the many literal `Footprint` builders are untouched. The parse is
textual: no macros, no `Self { .. }`, no enum variants, a struct whose header lies outside the
diff context is missed, and two unrelated structs of one name in different modules match. A
miss is "no finding". Findings are computed by the background worker, so a batch that forms
before the first pass finishes is not stopped.

Not verified here: nothing was run locally; the unit tests (`--test semantic_overlap`) and the
`it` module ran only through `run_check`.
