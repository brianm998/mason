# 1224: a replayed check attaches to its node job first

Status: accepted.

A job already sent to a node is attached to whatever room the node reports, as a nodes-only run already did (`sent || has_room`). Placement is asked only when there is no record. The finished result is written to disk before the ack, and a periodic pass renews the lease of recorded check jobs and cancels those whose run is over. Rejected: persisting every result in `.check`, which would change the record format read by `pending`.
