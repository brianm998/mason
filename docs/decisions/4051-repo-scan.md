# 4051: checks that read the whole tree run for every change

Summary: the suite `repo-scan` runs the rows of `.mason/repo-scan.txt` for every change, at every testing level and on every landing batch, and refuses a new tree-reading test or exit script that is not listed.

Such a check breaks on a change to code it never executes, so coverage selection does not pick it.

## Rules

- A row needs no build. A check that was only a text search moved from a cargo test to
  `scripts/check-repo-scan.py`; the lists it needs sit in `crates/daemon/tests/*.tsv`, unprotected,
  because every new landing test or test target edits them.
- Every `[impact]` line names `repo-scan`. A `"**"` line would have done it in one place, but any
  line that matches a path makes the path "mapped", so unmapped paths would no longer run everything.
- The landing `lint` tier names it, since that tier runs on every batch, one that lands before its
  tests included. `keep_on_skip` keeps it through a skip of all tests.
- The guard reads each file under `crates/*/tests` and `scripts/exit`. A reader is covered by a row
  or listed with a reason in `.mason/repo-scan-exceptions.txt`, which may only shrink: a row the
  merge base does not have is refused. Without a base branch (a shallow CI checkout) that comparison
  is skipped and said so.
- A row whose script is gone is skipped with a note, not red: #3751 deletes many of these scripts.
