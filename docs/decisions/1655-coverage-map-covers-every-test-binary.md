# 1655: The coverage map covers every test binary of the workspace

Status: accepted (task for exit 1665; selection is decision 1656).

## Decision

The coverage map covers every test binary of the workspace, not the one `it` target of
`mason-daemon`: each library and binary unit-test target and every integration target, keyed
`package/lib`, `package/bin:name` or `package/<target>`. A test is `binary/full test name`.

For each test the map holds the functions it ran and the files it opened, and for each function
and file the text fingerprint it had when the test ran:

- A function's fingerprint is its text with comments and blank lines removed. Attributes above
  a function are part of it.
- A file's "residue" fingerprint is the text outside its functions, minus single-line `mod`,
  `use` and `extern crate` lines. A `mod x;` line therefore never invalidates anything.
- A test's entry is valid while every function it ran and the residue of every file it ran code
  in are unchanged, none of the files it opened changed, and no file was added or removed in a
  directory it listed. A new map carries a valid entry over unmeasured, so a run measures only
  what no longer holds.

File reads are measured with `strace -f -e trace=file` where the runner has it; the compiler's
dependency files give the non-Rust files a build read. Where strace is missing the map records
`reads=0` and selection runs a changed non-Rust file's package whole.

The map is built in shards on GitHub (`MASON_SHARD`, `MASON_SHARDS`): from nothing the run uses up
to 10 runners, otherwise one per 500 stale tests. A node run is one unsharded run. The daemon puts
the shard files together; a test no shard finished is `pending`, and selection runs it.

The file is versioned (`version=2`). A file with no version line is the old format: it decodes as
covering only `mason-daemon/it`, with its modules as known files, and narrows nothing else. An
unknown version is no map. A new map is due when none exists, when the one on disk is the old
format, when a run left tests pending (after six hours), when it is a day old and Rust sources
changed, or when asked for: `mason schedule run covmap`.

## Why

The `it` target is 983 of about 4,600 tests. Every other target ran whole on every task because
the old map knew nothing of it. The old map was also invalidated by any change to the target's
`main.rs` text, which every new module line changes.

## Consequences

- The first map after deploy is a full build and run of every test of the workspace (about 4,600
  tests across up to 10 runners). Until it lands, only `it` is narrowed, by the old map.
- The map file is larger. Functions and files are interned and delta-coded; it was designed for
  about 4,600 tests, but has not been measured at that size.
- The landing batch still runs the whole workspace.

## Rejected

- Keying tests by module prefix as the old format did: it cannot say which function of a module a
  change reaches, and a module of every other target does not exist.
- Hashing whole files: a comment would invalidate every test that ran the file.
