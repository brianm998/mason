<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 4175: a quick group lands beside a full batch

Status: accepted. Extends decisions 2952 (the solo group) and 2880 (the post-land revert).

With `parallel = 1`, a group of tasks that needs only lint and a build (`verify = "after"`) waited
for the running full batch as soon as one member shared a lane or a file with it. On 2026-12-28 more
than thirty tasks waited behind two batches.

Decision:

- One quick group at a time runs beside the full batches. It takes no lane place and no
  speculation slot from a batch it shares no file with. A member that changes a file or a
  behaviour a running batch changes stays queued; the others start.
- No quick group starts while a running batch holds a repair commit: that batch verifies all of it
  again when the base moves.
- A task whose file the base has changed too still qualifies when the two merge cleanly and
  changed different functions of it. Functions are compared by their text at the merge base and
  on each side (`mason_landing::funcs`). Everything that is not a certain yes is a no: a file that
  is not Rust, a change outside a function, a file added, removed or renamed, a semantic finding.
- The post-land selection and the revert measure a landing against the commit it was pushed onto,
  not `commit^1`. For a landing that folded in a moved base `^1` is the batch's own tree, so
  `revert -m 1` would have undone what the base had. When the commit pushed onto is not a parent
  of the landing, MASON does not revert it by itself.

The trade-off: a quick group and the full batch beside it are linted and built together before the
push, not tested together. A break in behaviour between them shows in the run after the landing,
so develop can be red until it is reverted or fixed. The same holds for a function changed on one
side and its caller on the other.
