<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2707: a Land now mark is for one batch

Decision: the mark ends with the batch it was used in, whether or not the task landed. Before,
only `now_running` was cleared for a member that did not land, so a `now` task was batched alone
again and again ahead of the queue. A batch that lands nothing is `parked`, since `landed`
with an empty list misled the monitor. Touches protected files landing.rs and http.rs: needs
the owner's approval.
