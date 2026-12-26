# 3600: exit scripts run side by side only where a node is told to (#3879)

- **Order.** The selection file's order is the run's order: the daemon writes the change's own
  scripts first, so a budget cut falls on what it cares about least. No step sorts it.
- **Default 1.** `MASON_EXIT_JOBS` unset runs one script at a time, as before. GitHub runners keep 1.
- **Nodes opt in.** The node daemon's `MASON_EXIT_JOBS` is a number, or `auto`: cores divided by
  `max_jobs`, from 1 to 4. It is not on by default because the scripts that cannot share a machine
  have not been found by running them (stage note s3847); a wrong guess is a red landing. A value
  sent by the coordinator wins.
- **Mark.** A whole line `# mason: alone`. The other known mark is `# mason: cargo-only`; the exit
  guards refuse any other `# mason:` line, so a typo cannot silently do nothing.
- **No budget or limit changes.**
