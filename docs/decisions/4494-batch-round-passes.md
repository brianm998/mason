# 4494: a later round of a batch reuses what an earlier round passed

Context (#4465): a new round is assembled on the new base tip, so no kept run matches it, and
every test ran again although the round before had passed it on a much closer tree than any
member's testing step.

Decision:

- Each round keeps its tree, the tests that passed on it by suite family, and the tests seen red,
  in `rounds-<project>-<batch>.json` in the landing directory. A file, not memory, so that a
  restart that assembles the tree again still finds it. No store migration.
- A later round treats a record like one more member's passes: the selection over the difference
  between the two trees, under `member_passes`.
- Stricter than for a member's pass: a test the batch adds or edits runs, a test red in any round
  runs, and a difference in `.mason/` voids the record.
- A round whose tree moved while it verified records nothing: which tree a pass belongs to is
  not known. A cut suite, or one red without names, records no passes.
- A run that left tests out this way is a narrowed run: no whole green, no debt paid.

Trade-off: a test that depends on something outside its tree (the base's own history, the
machine) is not run again in a later round. The landing rule for member passes already accepts
that.
