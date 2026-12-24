<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 3607: leave out a node whose first runs of a suite are all red

A node is left out for a suite when its last 8 first runs of it were all red (rerun-passed
counts) and another usable host was red on at most half of its last 8. One rerun or a red
excused at the base still counts as red: a broken host also turns its own base run red. The
comparison with another host keeps a suite that is red everywhere from emptying the nodes, and
so the only host of a suite is never left out. After 6 h, or a green of the suite there, it gets
one run. This changes where runs go, not any verdict or gate.
