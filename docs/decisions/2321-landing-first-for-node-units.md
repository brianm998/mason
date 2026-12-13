# 2321: a landing batch is first in line for node units

Status: accepted (task #2521; needs the owner's approval, it changes the scheduler and
placement files).

Decisions 0750, 1208 and 1209 put landing first for GitHub runner units. The node pool is
ordered by the same rank, but a landing suite waiting for a runner only moved to a node that
had a free unit after lower-ranked waiters were counted. We rank by what is ahead of the
request, and offer a landing suite a node held by other work: it queues there first.

Rejected: placing a landing suite on a node outright when the batch starts. It would give up
GitHub runners that are free and bind the batch to one node's run times.
