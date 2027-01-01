<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 4725: the quick landing route allows a moved Cargo.lock and other entries of a list

Task #4990, approved by the owner on 2026-12-31. It loosens the condition for landing alone
under `verify = "after"`. Such a landing is still built, runs the regression set on the merged
tree before the push and the full tiers after it, and `max_unproven` still limits how many may
wait for that.

- A `Cargo.lock` changed on the base refuses only a task that changed `Cargo.lock` or a
  `Cargo.toml`, or whose changed files are not known. `Cargo.toml`, `build.rs` and
  `rust-toolchain.toml` refuse as before.
- A shared list file passes when the two merge without a conflict and no entry was added,
  changed or removed by both. An entry is a line of a `[resolve]` `sorted_rows`, `token_lines`
  or `generated` file, or a `[<group>.<name>]` table of a file in `table_lists`.
- Two added lines with one new row key (first column) or token key (before ` -- `) count as one
  entry, so the two sides cannot each add it in different words. Lines that were already there
  are compared whole, because `.mason/regression-tests.txt` has several lines with one key.
- A change outside every table of a table list (the file's header) refuses.
- `.mason/mason.toml` and `.mason/landing.toml` are never lists: they say how a task is tested.
- Every other file, and a file added, removed or unreadable, is refused as before.

`table_lists` is a key of its own, not part of `[resolve]`: it names files to compare, not
files a resolver merges.
