<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# 3487: what the CI card leaves out

A develop commit read red, and asked the owner, when a `mason-cache` or Android run was cancelled
beside green ones, or when a tag's release workflow ran on it.

Decided, for the card only:

- A cancelled run with no failed job and no job at its time limit says nothing about the commit,
  so it is left out. With a failed or timed-out job it still reads red.
- A run whose jobs cannot be read is not guessed at: the previous reading stays and goes stale.
- The release trains' workflows are not the branch's CI.
- The card says which runs were left out and why.

The release gate keeps counting a cancelled run as red: a release needs every run it counts to
have passed.
