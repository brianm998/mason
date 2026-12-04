# 1606: a known-red build entry is lifted by a whole green run and reopened only by a real failure

Decision: `ledger_run` reopens an entry only when the re-run's parsed results (or failing list)
name the test; a pseudo-test (`build`, a banner) is reopened only by a red run that failed as a
whole (`Build`/`Nameless`, or with failing names). Setup failures, vacuous, stopped and network
runs leave the entry and its `last_seen_ms` alone. `baselift` also accepts `suite_green` (written
only by whole, non-narrowed green runs) as proof for pseudo entries, at a base descending from
`first_base`, newer than `last_seen_ms`, with tests executed. Named tests still need a baseline
listing them as passed. The re-run's output tail is kept as `ledger-rerun-<suite>.txt` in the task
directory.

Why: a substring match of `build` made any non-green re-run of a `build-...` suite reopen the
entry, and no proof ever reached `build` for a regex-parser suite (star #1543).

Trust: `suites.rs` is protected and this changes when a known red is lifted; owner approval needed.
Not verified: the live star entry; a setup failure that surfaces as a nameless red `Product` still
reopens a pseudo entry (indistinguishable there). Tests were not run locally.
