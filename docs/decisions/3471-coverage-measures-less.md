# 3471: the exit-script coverage job measures less and picks what it did not measure

## Decision

- **Out of date is not "measure now".** Unmapped, edited, retried and old (3.5 days,
  `REFRESH_AFTER_SECS`) scripts are measured. An entry a change may have altered keeps its place in
  the map at its old commit, which is the mark, and waits for its age.
- **Early only where it pays:** at most 5 changed functions or files that the script ran, each ran
  or opened by at most a tenth of the map's scripts (at least 2). A change with no such item (build
  input, new file, `mod`/`use` line) does not by itself make a script early.
- **Bound:** `[exitcov] runner_hours_a_day` in `daemon.toml`, default 20, over the last 24 hours, in
  the order unmapped, edited, retried, old (oldest first), affected. A shard is charged its scripts'
  measured seconds plus 10 minutes. Runs already going are waited on. `left.txt` (shown by
  `status.txt` and `exitcov-status`) says what was left.

## How a selection treats an entry at an older commit

`decide` compared the change with what each entry lists. `moved` (files changed since the map's own
commit) makes a hunk in such a file pick every script that ran the file. It did not follow calls: a
function newly called from a listed one, in a file that had not moved and that some other script
ran, picked only that other script.

Now, for every entry not at the change's base, `pick_newly_called` also picks the script when a
function it lists changed since its commit (all of that function's calls count, not only added
lines, so a flipped condition inside it is covered) and that function can call, directly or not,
a function the change touches. Code added outside any function in a file it ran counts the same way,
as does a listed function that moved. Calls are matched by name without types: `Type::name` only in
that type's `impl`s, `.name(` any function of the name, and naming a type pulls in its trait impls.
If git or the tree cannot be read, the script is picked. The landing tier takes these picks after
the scripts that really ran the changed code, so they do not push those past its budget.

## What this does not show

The resolution is static and textual. It can miss:

- a changed function whose **return value** makes an unchanged caller take a branch it did not
  take before;
- calls made only through a `macro_rules!` body, a serde or clap attribute naming a function in a
  string, a conversion whose target type the code never names (`.into()`, `Default::default()`), or
  a `use x as y` rename;
- code switched on by a Cargo feature.

Those scripts are still measured at 3.5 days and no entry lives past 7. Matching by name also picks
more than needed: a change to start-up code will pick most entries that are out of date.
