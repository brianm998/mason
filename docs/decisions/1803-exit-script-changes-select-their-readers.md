# 1803: Exit-script changes select the scripts that read them

Status: accepted (stage 1813).

The narrowed exit-script pick skipped `scripts/exit/*.sh` paths, so guards reading the directory never ran for a changed or new exit script.

## Decision

- Edited or deleted exit script: pick it (if runnable) and every script the map says opened it.
- New exit script: also pick scripts that read at least two files of that directory and at least half as many as the map holds scripts (directory enumerators).
- Rule 4 is unchanged for non-script files: a new file the map has never seen selects nothing.
