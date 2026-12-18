# 2920: one green store keyed on tree and suite family

Summary: a pass is recorded once per tree and suite family, whichever host ran it, and the build floor and nightly read it.

Greens were split by host kind (`github`, `node`) and by suite hash, so a node's pass did not spare a
GitHub run and `cargo-unit` passes did not count for `cargo-workspace`. Every row now uses the kind
`tree`; `cargo-unit` rows use `cargo-workspace`'s definition hash. The complete listing of a whole run
stays under the suite's own hash: a unit build holds no integration target, so it must not mark the
workspace built. Changing the key abandons old `github`/`node` rows (they age out in the store's
keep window). Protected paths (suites/**, landing.rs) need the owner's approval.
