<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 4138: held reports of one defect join by a shared name

**Decision.** Two held reports that name the same file also join when both name:

- the same test or item path, `module::name` with at least two underscores in `name` (the last
  two segments are compared, so a longer prefix does not matter), or
- the same upper-case identifier with at least two underscores.

A name that more than five held items of the project already contain is left out.

**Why.** Six tasks reported one defect in ten minutes without line numbers or a `name(` form, so
nothing reached the three reporters that file it (#3852). Two underscores keep short, general
names out.

**Trade-off.** Two defects in one file around one test or variable are counted together. The
result is only a proposed task that waits for the owner. The reporter limit and the weekly caps
are unchanged.
