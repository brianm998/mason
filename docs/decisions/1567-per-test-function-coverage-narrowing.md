# 1567: `it` is narrowed by function coverage per test

Status: accepted

Per-module file coverage picked over half the `it` modules for most `src` changes, so `it` ran whole. The map now records the functions each test ran and a hash per module. A change whose lines all sit in functions the map knows picks the tests that ran them, by name; anything else (struct, const, unknown file or function, no diff lines) keeps the file-level pick and then the name scan, so no change picks fewer tests than before. Modules are fitted by their own hash instead of `main.rs`, and a new or changed module runs whole. Test names go in as libtest substring filters, which leaves `suites.rs` alone. Functions are keyed by file and bare name: a name shared inside a file widens the pick, never narrows it. Not measured: the median `it` tests picked over real landed diffs (no real map was made).
