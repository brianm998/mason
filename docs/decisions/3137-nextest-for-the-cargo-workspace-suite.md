# 3137: the cargo-workspace suite runs under cargo-nextest

Decision: the suite's four test commands run through `scripts/test-shard.py` with
`MASON_TEST_ENGINE=nextest`, which hands over to `scripts/nextest-run.py` (cargo-nextest, pinned in
`scripts/install-nextest.sh`). A test that hangs is killed after `terminate-after` of its own
`slow-timeout` instead of holding a slot for the suite's 60 minutes; a failed test is retried
once and a pass on the retry is a flaky pass; shards are `--partition hash:K/N` over one archive
built once (`cargo nextest archive`), which replaces the prebuilt pack and its lists.

Why: between 12-12 and 12-19 mason's test steps spent 120 suite-hours rerunning failures, hung tests
held slots for 600-3,600 s, the pack sent to shards lacked fake-claude (#3327) and test binaries
ran one after another.

How the daemon keeps working: nextest's status lines are rewritten to libtest's, so the regex
parser, the in-place flaky mark and `test-shard:` summary lines are the same, and the commands keep
naming `test-shard.py`. The libtest engine stays behind `MASON_TEST_ENGINE` as the fallback.

Not decided here: reading nextest's JUnit or libtest-json instead of its human lines (needs the real
format checked on a machine with nextest); per-test timeout overrides from measured times; moving
`rerun`, `fast_command` and the build steps to nextest; dropping the libtest engine.
