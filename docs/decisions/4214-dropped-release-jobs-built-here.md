# 4214. A release job GitHub drops is built on the coordinator Mac

GitHub dropped 20 of 120 macOS release job attempts in nine days, each after 15 to 64 minutes.
The owner's rule (2026-12-29): GitHub failing to produce a Mac runner is never a failure, only a
signal to build the job here. GitHub reruns are the backup.

- The recipe (command, files, needs, credentials file) lives only in the machine's registration
  file. A repository must not be able to name a command that runs with signing credentials.
- A job no runner took is built here on any attempt, when no attempt of it ran an upload.
- GitHub does not give the workflow's job graph, so the recipe's `needs` does: skipped dependants
  of a lost job are built after it, with the run's artifacts and the earlier jobs' files.
- A local failure is not final while GitHub reruns remain, nor the end of those reruns while a
  local try remains (two per job). Without room, MASON waits when GitHub cannot go on.
- The job's `compile` lease ranks in the release work class, ahead of landing.
- An upload from here is never repeated by MASON: anything but success is `unconfirmed`, unless
  the recipe says it marks its uploads (`marks_upload`) and it had not. Uploading jobs go last,
  only when GitHub has nothing left to run, and after one GitHub is not asked again.
- One local release job at a time on the machine, because the release scripts edit the user's
  keychain search list. MASON saves and restores it.
- A job a daemon restart interrupts is killed and started again here, not handed to the step
  host: the host writes output to disk as it comes, which would keep it unredacted.
- A tag that moved, or a sha on neither the base nor the release branch, is refused.

Rejected: a self-hosted GitHub runner (the repositories are public, so a pull request from a fork
could run code on the Mac); building here first; marmot (no distribution certificates).
