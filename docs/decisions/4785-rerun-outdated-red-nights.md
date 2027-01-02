# 4785: An outdated red full CI run is rerun at its own commit

Status: accepted. Replaces the part of [1175](1175-no-rerun-of-cancelled-or-outdated-full-ci.md) about a develop head that has moved.

Decision 1175 did not rerun the failed jobs of a run whose commit develop had left, to save runners on code that might already be fixed. develop moves during nearly every nightly run, so no night was ever rerun and flaky jobs could not be told from real reds (red 9 nights of 9).

The failed jobs of such a run are now rerun once, at the run's commit. The night's verdict is that commit's verdict after the rerun: green only when every job ended green on one of the two attempts (warn-only and passes-alone failures aside), red when a job is red twice, otherwise cut off. A flaky job does not make up for one that never passed, on the head or off it. The price is the runner time of the failed jobs each red night.

Reds of a run whose commit is no longer develop's head when the rerun is judged get their fix tasks, which say to check the failure on the head, but do not enter the known-red ledger: landing excuses a test in the ledger, and an old commit's red may be fixed already. The price is that landing does not excuse a red of last night that is still there.

Unchanged from 1175: a run cancelled by someone is not rerun; a manual run cancels the rerun of an outdated commit. An outdated run in which nothing failed (every non-green job cancelled or timed out) is not rerun either.
