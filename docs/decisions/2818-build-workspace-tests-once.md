# 2818: build the workspace tests once per sharded run (#2892)

## Decision

GitHub: a `build` job compiles the tests and ships the test executables plus helper binaries as
the artifact `mason-prebuilt` (a tar, so modes survive); each shard downloads it and runs
`test-shard.py --prebuilt`. Node split runs are left as they are.

## Why not the node

Each part runs in its own slot checkout, at a different absolute path, and tests bake
`env!("CARGO_MANIFEST_DIR")` at compile time and find helpers from the executable's own path. A
cloned target directory would point at the build's checkout, not the part's, so the clone is not
sound without every part running at the build's path. Left unchanged; (d) is not done.

## Doc tests

Unchanged: they run per shard as before, only for the packages in `.mason/doc-test-packages.txt`
(today only `mason-pipeline`), so one shard compiles one package.

## Measured, and not measured

The sizes and the upload/download time of the artifact were not measured here: that needs a green
develop run on GitHub (the task's (a) gate; #2886 and #2891 had not landed on this base). The
stop rule stays the owner's: if the executables plus helpers exceed about 3 GB compressed, or the
download takes longer than the 96-126 s compile it replaces, revert the workflow change. #2891 had not
landed, so helpers are taken from cargo's own artifact list (every non-test executable built).

## Safety

No test is skipped when the artifact is complete: the shard lists each shipped executable and runs
its share exactly as before. An incomplete artifact (missing file, no manifest, failed build job) is
a failure naming it, never a silent rebuild.

## Trust

Needs the owner's approval: `.github/workflows/mason-run.yml`, `scripts/test-shard.py`.
