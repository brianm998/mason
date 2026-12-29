<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# 4059: an edited test names a suspect, one run proves it

Task #4326. Extends the `blame-by-author` rung (decision 2625).

- A failing test the base has, whose function (attributes included) exactly one member's diff
  changes, removes lines from or inserts lines into, makes that member a *suspect*. Two such
  members, or none, gives no answer.
- A suspect is not proof: another member may have broken what the test checks. The failing
  tests with a suspect are run alone on the batch's tree without the suspects. Green sends the
  suspects back; anything else blames nobody and the ladder goes on.
- A test a member added is blamed with no run, as before. Where one red has both kinds, the
  added tests are not part of the run, and a red run blames nobody at all.
- The trade: one build and one filtered run of up to one tree, against a search of many.
  A test edited together with a helper outside its function is not seen as edited.
