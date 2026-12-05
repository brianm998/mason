# 1656: Cargo tests are narrowed by changed files and the coverage map, never by words

Status: accepted (task for exit 1666; the map is decision 1655).

## Decision

A task's cargo tests are narrowed only by which files it changed and which tests the coverage map
says ran them. No word, stem, crate name, test name or path is matched against source text. The
old `references`, `contains_word`, stem matching and name-scan fallback are deleted. When the map
does not know something, the test or the binary runs.

1. A new test, or one whose own text changed (comments and blanks removed), runs.
2. A changed function selects the tests the map says ran it. A hunk outside every function
   selects the tests that ran any line of that file.
3. `mod` and `use` lines, comments and blank lines select nothing by themselves.
4. A new file selects nothing by itself. A new module file of a directory test target runs as a
   `module::` filter; a new test file runs whole.
5. Build inputs (`Cargo.toml`, `Cargo.lock`, `build.rs`, `rust-toolchain*`, `.cargo/**`) select
   everything their package reaches, with its dependents' integration targets; the root ones
   select everything. A non-Rust file selects the tests that opened it where the map measured
   reads, and otherwise its package whole.
6. No map, a binary the map does not cover, or an existing Rust file the map has no record of:
   that binary (or the file's package) runs whole.

What changed in a function comes from comparing the worktree's text with the text at the merge
base with `origin/develop`; a base git cannot answer for makes the package run whole.

The picks are test-name substring filters after `--`, one group per binary, with the
"narrowed to N test groups ... by the coverage map of <commit>" notes kept. All tests of a binary
picked means it runs whole. A filter list over 12,000 characters is first compressed to module
prefixes, and if still too long the binary runs whole. The "more than half of the tests" shortcut
is dropped: a count threshold would be a guess, and the length limit is the only limit that
cargo's command line imposes.

The landing batch still runs the whole workspace, so what is left out here still runs before
anything reaches `develop`.

## Measured

Against task 1641's real diff (merge base `9e4fd6d6b6`, 18 changed files) with the map the daemon
holds today (old format, 975 tests listed as 983): of the 983 `it` tests, 883 are picked by the
whole diff. By file: `config.rs` 883, `adapter_registry.rs` 799, `daemon.rs` 796, `jobs.rs` 478,
`holds.rs` 358, `pacing.rs` 339, `file_hold.rs` 48, `projsettings.rs` 16, `usersession.rs` 14,
`providers.rs` 5, `ownersteps.rs` 3, `http.rs` 2, new `proxy.rs` test file 1. That diff edits a
static and a struct in `adapter_registry.rs` (outside every function, so every test that ran any
line of the file) and widely used functions in `config.rs` and `daemon.rs`; it is a bad case for
narrowing, and a small one is narrower. The other binaries of the package run whole until the new
map exists, as the old map does not cover them.
