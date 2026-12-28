<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# 4053: a stacked batch behind a base that moved

Task #4328. A batch built on the batch ahead of it (A) keeps its green first round when A lands
a different commit, if git shows that commit is the tree it was built on with only the base folded
in. It then promotes as a batch whose own base moved: lint and the build on the folded tree when
the move matters to it, suites owed to the full test. There is no rule of its own for stacked
batches.

"Only the base folded in" (`git::only_base_folded_in`), every step of the landed commit's
first-parent line back to the built-on commit:

- is a merge of two parents whose second parent does not hold the built-on commit;
- has exactly the tree `git merge-tree` makes of the two parents, so a fold that needed a
  resolver does not count.

Otherwise, and when git cannot say, the batch is rebuilt. It is also rebuilt when its own round
was red, or when A's verified tree was ever red, even if A landed it in the end.
