<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# 3886: no empty store beside backups

## Decision

`masond` does not create a database when none is at the store path and `runtimes/backups/`
holds a `stranded-*.db` or `store-*.db` file. It names the files and exits, recording `refused`
so the crash rule does not count the start. A demo is not checked.

## Why

A missing database there means one was lost, not that the install is new. An empty daemon looks
healthy and shows no tasks.

## Trade-off

An owner who deletes the database to start afresh must also move those files out of
`runtimes/backups/`. The message says so. `selftest-*.db` copies do not count.
