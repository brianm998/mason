# 2062: A narrowed suite's command and build take the project test without --workspace

Status: accepted.

- `with_project_test` fills `{project_test}` in `command` and `build` with the narrow form (the
  project's `test` with ` --workspace` removed) when the suite is `narrowed`. `dev_command`,
  `dev_build` and `dev_shard_command` already took the narrow form; a whole suite keeps the full one.
  Reason: a landing batch narrows (`narrow_for_batch_plus`) before the fill, so `command`/`build`
  hold the expanded `dev_command`/`dev_build` with the placeholder still in them. Doing it in the
  fill covers every caller that fills a narrowed suite (`run_suite`, `run_over` reruns,
  `batch_reuse`) without giving `narrow_for_batch_plus` the project's test command, which it does
  not know and the landing code would have to look up in a second place.
- `rerun` keeps the full form. It names tests with `--exact`, and a rerun has to find them in
  whichever package they are; without `--workspace` it would run only the root package.
- Guard: `run_suite` refuses a narrowed suite whose final `command` or `build` has both
  `--workspace` and a `-p`/`--package` group, with a note naming the suite, instead of running
  the whole workspace once per group. It is a new refusal, not a weakened check.
- The task test step (`narrow_step`, `narrow_packages_for_step`) needs no change: it narrows the
  suite `with_project_test` has already filled, so its `dev_command` is already the narrow form.
