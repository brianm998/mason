# 1224: a replayed check takes the run it already has

Status: accepted.

A job already sent to a node is attached to whatever room the node reports, as a nodes-only run already did (`sent || has_room`), and the call queues for nothing. Placement is asked only when there is no run to attach to or take. A node result is written to disk before the ack and a collected GitHub record is read as the answer; both are reused only under an undelivered `.check` record of the same tree and command, so a red stays red. Suite test steps and landing runs keep no node result, since they reuse ids for runs that must happen again.

Rejected: keeping results in the `.check` record, which `pending` and the reaper read.
