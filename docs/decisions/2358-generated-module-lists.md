# 2358: Generate the daemon's module lists from the directories

Status: accepted (task 2418).

`crates/daemon/src/lib.rs` and `crates/daemon/tests/it/main.rs` held one hand-written `mod` line
per file and were the most-edited files of the repository, so every batch conflicted on them, and
a file with no line was silently never compiled. Both lists are now generated: `lib.rs` by the
daemon's `build.rs`, `tests/it/main.rs` by the build script of a new crate, `mason-it-modules`.
The rule (every `src/*.rs` but `lib.rs`/`main.rs` and every `src/<dir>/mod.rs`; every
`tests/it/*.rs` but `main.rs`) lives in `mason-modlist`, which the build scripts and
`affected::dir_target` share. The generated file defines a macro that expands to the `mod` items,
so the files are found next to `lib.rs`/`main.rs` and a file's own submodules keep their place
(`#[path]` would make `jobs.rs` look for its children beside itself). The generator for `it` is
a dev-dependency of the daemon, so its watch on `tests/it` belongs to a separate Cargo package.
The integration target and its existing `cargo test -p mason-daemon --test it` callers stay in
place. The build script watches the directory for additions and removals. A proc macro would
need a separate way to tell Cargo when a file appears. `fold_recheck_beats.rs` moved beside
its standalone target so discovery has no per-file exclusions.
