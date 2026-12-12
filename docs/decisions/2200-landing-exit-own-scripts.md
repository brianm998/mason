# 2200: the landing exit tier runs the batch's own scripts

Supersedes the selection part of decision 2161 (the tier itself, and its docs-only skip, stand).

`exit-scripts-landing` now runs the union of the exit scripts the batch's members add or edit and
the ones red for a member in its last round (`greenreuse::check_exit_red`), given as
`MASON_EXIT_ONLY`. The coverage map is not read for the landing tier. An empty union runs nothing,
and the batch note says `not run: no exit scripts in the batch`; an empty list never means every
script. A bisect or split step narrows from its own part's tree. Base runs keep the map selection.
The suite has `timeout = "20m"`, a guess sized for a few scripts.

Why: the map selection took 790 of 954 scripts in 14 of 14 overnight runs and 11 runs hit the 87-88
min budget; run on every batch it would have delayed every landing. The owner asked on 2026-12-11
for fast landing and the full run nightly.

Given up: another task's break of an older exit script is no longer caught at landing; the nightly
`[schedule.full-ci]` run (01:00) finds it and files a ticket.
