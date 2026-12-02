# 1546: an exit script that did not run is not a flake

Decision: names whose failing line was `not run: out of time` are dropped from the flaky path in `suites.rs`. They are not passed to `record_flaky` or `autoquarantine::consider`, and the note says they were not run in the first attempt and ran in the rerun. A migration deletes existing flake rows containing `(not run:`.

Why: they ran at most once, so "flaky, passed on a rerun" was false and polluted flake counts and quarantine inputs. When every flaky name was a not-run one, the suite outcome is Green, not Flaky.
