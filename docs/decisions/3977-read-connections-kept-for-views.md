# 3977: read connections kept for interactive threads

Context: masond's reads shared three connections, waited for with no limit and in no order, so
one long background query delayed every monitor view (task #4216).

Decision: the store keeps a second set of read-only connections that only threads marked
interactive may use, one for each `views` thread. The choice is by calling thread, so no `Store`
method changes its signature. Background work queued on the `views` pool opts out with
`mason_store::in_background`.

Consequences:

- A route that builds a monitor view belongs on the `views` pool.
- Changing the number of `views` threads means changing `RESERVED_READERS` with it.
- A thread a view starts itself is not marked and reads from the shared set.
