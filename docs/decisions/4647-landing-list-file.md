# 4647: A landing run reads the names it leaves out from a file

A landing command carried the names to leave out as `--skip` arguments, so only as many fit as one
command line holds; the rest ran again.

Rule: for a suite whose landing command goes through `scripts/test-shard.py`, the command is built
without the names. A run on this Mac writes `<log dir>/<id>-<suite>.left.json`, in the form of
`.mason/run.json` (`skip`: already passed; `leave`: left out by the test groups), and sets
`MASON_RUN_JSON` to it. The variable is the default of `--run-json` in `test-shard.py` and
`nextest-run.py`, and neither passes it on to the tests. A runner elsewhere never gets the variable:
it reads `leave` from its own `run.json`, now also when the run is not split. What may be left out
is unchanged. Any other suite keeps `--skip` and `fit_left_out`.

Safety: a list that cannot be written is not named, and one that cannot be read is empty, so every
picked test runs. An explicit `--run-json`, or `.mason/run.json`, that cannot be read is still an
error. Since the command no longer changes with the list, the names are part of what a run records
about itself (`RunInfo.skips`): after a restart, an earlier run that left out more is not attached to.
