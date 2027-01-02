# 4781: what a takeover owes a scheduled suites run

Decision:

1. A `suites` schedule's run that holds its slots is a cost of a takeover, as a
   test step is. A planned update inside the gap waits; an urgent one does not
   count it.
2. The drain of an update that is not urgent waits for such a run unless the new
   daemon would go on with it: a nightly whose checkout stands at its commit
   with a step host or a remote run of it left.
3. A run that is gone on with keeps its row and its commit, even when the base
   has moved. The next schedule run tests the newer tip.

Why: the nightly runs take hours and start over when cut, so planned updates at
night cut most of them. Running the rest of an older commit loses less than
starting again on a newer one. An urgent update is worth one repeated run.
