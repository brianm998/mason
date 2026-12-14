# 2342: an adopted run counts in the verdict

Status: accepted (owner approval needed: verdict logic).

A resumed `direct-ci` batch picks the same ref name (`next_n` restarts per process), reads the
floor from that ref (its own earlier run) and `trigger` adopts that run; the floor then hid it.

Decision: `trigger` remembers the runs it adopts; the verdict counts a run if `id > floor` or
it is in that set. The floor stays, so older runs on a reused ref are still ignored; the set
only holds runs of the pushed commit on the same ref that were not cancelled, so a batch never
lands on another commit's run or on a cancelled one.

Ref names: the counter is not persisted and the remote is not scanned. We rely on adoption
being safe: if the name is reused with the same sha the run is adopted; if the resumed head
differs, the old run has another sha and is not returned by the sha query, and the new push's
run is above the floor.

Not verified: against real GitHub; a daemon-level restart run.
