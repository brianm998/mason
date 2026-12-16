# 2636: a changed plain `use` line picks the tests of its own file

Decision: this supersedes rule 3 of decision 2335 for plain `use` lines only.

- `covtext::Change.uses_only` is true when `decls` is true and every added, removed or changed
  declaration entry is a plain private `use ...;`: no `pub`/`pub(crate)`, no attribute line above
  it, no glob, not `as _`.
- Such a change no longer runs the package whole with its dependents. It takes the file-level pick
  (the tests that ran any function of the file); the note reads "a `use` line changed (N tests
  reach the file)". A file the map has no record of still runs whole (`unplaced`).
- `pub use`, globs, `as _`, attributed `use` lines, `mod` and `extern crate` keep rule 3.
- The nightly full test remains the backstop.

Not verified: the replay over the task merges since 2026-12-10 (`mason narrowing replay`, with and
without the change) was not run in this session, so no totals and no list of missed past rereds
exist. Until it is run, whether `use` lines that import from another workspace crate must stay on the
whole rule is open.
