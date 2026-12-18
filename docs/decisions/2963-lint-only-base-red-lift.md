# 2963: a lint-only base-red freeze lifts on a green run of its suites

Status: accepted (task 3178)

A post-land freeze on a suite with no CI job (`lint`) had an empty glob list and was never lifted
by `lift_base_red`; only the fix task landing cleared it. The trailer now also names such suites
(`suites=`), and a newer base commit makes the daemon run them once; all green lifts the freeze.
The fix task is left alone. Rejected: lifting on a newer commit without running anything (it
would lift on a still-red base). Changes `crates/daemon/src/landing.rs`, a protected file, by
the trailer only.
