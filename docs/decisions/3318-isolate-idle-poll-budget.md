# 3318 — Give the idle poll budget test private counters

The git and HTTP counters aggregate a rolling minute of events by source location
across the entire process. In the daemon integration binary, tests such as
`outside_push_post_land` call the same outside-push poller. A sibling can add a
git spawn between the baseline and the final read, making an idle pass appear
active. Reading the final count twice also allowed an increase between reads to
cause subtraction underflow.

Run the existing test by exact name in a child process. The complete argument
list identifies the isolated invocation and prevents recursion. A direct run
with those same arguments also selects this test alone. Require a successful exit
and a line emitted after the assertions because libtest accepts an empty
selection. This costs one process
launch and lets other tests keep running in parallel. A lock local to the budget
test would leave other callers free to update the counters.

Use one final snapshot per counter and saturating subtraction to handle expired
entries. The rolling window can still hide activity if older entries expire during
the measurement. This change isolates callers and leaves production accounting
unchanged. The diagnosis follows from the shared counter implementation. We did
not establish which sibling ran during each historical failure.
