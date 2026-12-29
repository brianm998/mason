# 4214. A release job GitHub drops is built on the coordinator Mac

GitHub dropped 20 of 120 macOS release job attempts in nine days, each after 15 to 64 minutes.
The owner decided (2026-12-27): after the first drop MASON builds the job on this Mac, and GitHub
reruns are the backup.

- The recipe (command, files, credentials file) lives only in the machine's registration file.
  A repository must not be able to name a command that runs with signing credentials.
- Only a job no runner ever took, on its run's first attempt, is built here, so no attempt of it
  ran a step. A drop beside a real failure is not built: the build cannot become ready.
- An upload from here is never repeated by MASON: anything but success is `unconfirmed`, and an
  owner retry of such a build is a new build.
- One local release job at a time on the machine, because the release scripts edit the user's
  keychain search list. MASON saves and restores it.
- A job interrupted by a daemon restart is not resumed: its process is killed, the list
  restored, and it goes back to GitHub (or `unconfirmed` if it uploads).

Rejected: a self-hosted GitHub runner (the repositories are public, so a pull request from a fork
could run code on the Mac); building here first; marmot (no distribution certificates).
