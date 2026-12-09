# Task runs on GitHub get the poll beat (#2108)

Status: accepted.

A poll that sees a task's GitHub run alive is activity, so "no output for" means GitHub
showed no change. The beat is installed in `suites::run_remote` (where the step run id is
known) rather than in `site_for_run`, which only knows the task. Counts are set from the
parsed output when a run ends, for suites without a plugin parser. No protected path changed.
