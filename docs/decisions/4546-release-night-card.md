<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# 4546: where tonight's card comes from

Task 4299. What it shows is in [releases.md](../releases.md), "Seeing the night".

- The daemon keeps tonight's rows in the store's `meta` table (`release_night_card`). Building a
  view or answering `GET /releases/night` reads the store only: no git, no network.
- Inside the window the rows are the night's record, as the tick just decided it.
- Outside the window the tick runs the same planning on a copy of the record that starts and
  keeps nothing, at most every five minutes. It does not ask CI for a commit (that would be
  GitHub calls all day), so the plan does not say that a train will wait for CI.
- A request by the owner takes such a look at once, so the card is in the new order when the
  request is answered. It costs the request the same git reads a tick does.
- One row per train, not per project: trains of one project have their own tickets, state and
  reason. A row is named `project/train` only when the project has several, and only its first
  row carries the buttons, which act on the whole project.
