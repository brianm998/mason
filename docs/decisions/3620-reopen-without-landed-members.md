# 3620: a reopened batch does not wait for members that landed or were parked

Status: accepted (#3898). Extends [1841](1841-reopen-verifying-batch.md) and [1375](1375-passing-half-lands-early.md).

A red batch that lands its green part early (1375) was always abandoned by a restart: the offer named every member of the resume record, and a landed task never rejoins the queue.

- Only the members still to be verified are waited for. Those in the row's `landed` or `parked`, and those the batch held back, are carried apart. A remaining member that is missing, or whose head moved, drops the batch as before.
- The reopened batch starts with what it had landed and parked. They are not merged, landed, reported or sent back again. Every later note keeps the note the row had at the restart.
- A recorded tree that held a member no longer waited for is not the tree of the remaining ones. It is not resumed: the remaining members are assembled again on the current base, in the same batch, in a new round. Stored verdicts are keyed by members and base, so no green is carried to another tree.
- A batch with no member left is not offered: it is finished (`landed` if anything landed, else `parked`).
- A batch that was promoting after a red round is still refused. The reopened batch now knows its landed and parked tasks, but reopening a second promotion was not examined or tested.

The landed commit of a reopened batch is the row's head if that is on the base, else the base's tip: the row does not keep the early landing's commit once a later round has recorded its own tree.
