<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 4017: a lint red may name its file anywhere in a line (#4256)

Landing reads a lint red's files from `--> path`, `Diff in path` and `path: message`. Only when
those name none, it takes every word that is a path of the batch's union diff, with quotes,
brackets and trailing punctuation removed. Lines ending in `... ok` are skipped.

Only diff paths count, so prose names nothing. The guard scripts keep their wording, because
tests and recorded CI logs quote it. Who is blamed for a file several members touch, and for a
compile error, does not change.

The cost: a red line that merely mentions a changed file (say, the script that ran) can send its
one author back, where before a repair was tried first.
