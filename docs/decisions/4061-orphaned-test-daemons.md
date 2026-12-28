<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 4061: which left-behind test daemons masond stops

A running daemon looks every ten minutes (on its sweeper, first after ten minutes of uptime, so
the short-lived daemons of tests never do).

It sends TERM, then KILL, only to a process that is all of: named `masond`; exactly one
`--data-dir`, under `/tmp/mason-s<digit>...` with no `..`; parent process 1; this user's; older
than two hours. The command line is read again right before each signal.

It removes a `/tmp/mason-s<digit>...` directory (never a link) of this user when no process's
command line names it and no open file of the user is inside it, and either its daemon was just
stopped or it has not changed for a day. If the processes or open files cannot be listed, it
removes nothing.

The task asked for `/tmp/mason-s*`; a digit is also required after the `s` because exit scripts
are named that way, and the narrower pattern cannot catch another folder of MASON's.

Choosing by parent pid alone once killed unrelated services (see
`.mason/rules/foreign-process-kill.toml`), so every condition above is required together.
