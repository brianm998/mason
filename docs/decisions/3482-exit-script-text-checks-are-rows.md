<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 3482: an exit script that only reads text becomes a lint row or is dropped

Status: accepted (#3751; the owner approved the removal of these classes on 2026-12-22).

## Decision

- A check over repository text is a row of `docs/exit-scripts/lint.toml`, not a script.
  `it::exit_scripts_shrunk::no_exit_script_only_searches_repository_text` runs the census
  classifier and refuses a `text-lint`, `wrapper` or `dead` script.
- A check is dropped, not converted, when it is about the wording of a stage note, decision record
  or source comment or the text of a script removed with it, when a named cargo test or gate already
  makes it, when the build fails without the thing, or when it is out of date and failed on the
  base. Each drop is listed with its reason in `docs/exit-scripts/converted.tsv`.
- When in doubt the check is a row. A row costs nothing to run.
- `cargo+text` scripts are left for a later task, as the task allows: splitting them needs each
  cargo filter confirmed against the test lists.

## Consequences

A change to only client or docs files does not select the cargo run that holds the rows, so a row
on them can go red first on `develop` or in the full test.

A row that guards a symbol name goes red when the symbol is renamed, as the script did. Such a
rename now edits `lint.toml`, which is protected.
