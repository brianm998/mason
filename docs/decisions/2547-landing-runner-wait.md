<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2547 Hold landing batches for runner capacity

Batches #1546 and #1551 lost their completed verification when GitHub gave back lint and the node was full. The missing runner supplied no verdict on either integration tree.

When GitHub returns an unpicked hosted check that must run off the coordinator, give back its runner units and look again for a node or a runner grant. Back off between placement attempts. Bound the new pickup window by the smaller of the configured pickup timeout and the check limit. A check picked up within this window keeps its normal command timeout. A retired dispatch still pending cancellation keeps its record until the reaper settles it.

Landing retries tagged infrastructure errors from hosted checks. It runs the check up to three more times before recording the batch as `waiting` and probing for recovery with backoff. The batch retains its integration tree and completed evidence. It uses its previous phase when verification continues. A restart can reopen a waiting batch using the existing resume record and tree checks. Suite runs that already wait on environmental errors keep using their existing mechanism.

This changes the protected landing gate because it requires an actual check verdict before advancing and retains the batch while the check has no verdict. The lint attribution and normal red handling still apply to a result from the command. Live GitHub and node saturation and a live takeover during the hold were not verified.
