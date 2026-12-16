# 2434: the test-only gate hooks are one file, read only in a `test-config` build

Decision: the daemon reads `MASON_TEST_CONFIG` (a `key=value` file) only when built with the cargo
feature `test-config`; the seven gate hooks it replaces are no longer read from the environment at all.

Why a feature and not `cfg(test)`: `cfg(test)` is set only for a crate's own unit-test build. The exit
scripts and the integration tests run the ordinary `masond` binary, which is built without it, so the
hooks could not work there. A feature is off in a release or `mason update` build and on where the tests
ask for it (the dev-dependency on itself, and `--features mason-daemon/test-config` in the scripts).

Consequences: an exit-script build and a production build are different binaries; `s2659.sh` keeps the
feature-off build honest. Anyone who builds a daemon with the feature enables the file; do not ship it.
