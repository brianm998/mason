# 3453: an update keeps tasks, history and configuration

From the first beta on, an update from any published release keeps tasks, their history and the
configuration, with no conversion by hand. A removed or renamed setting keeps working under its
old name for at least two published releases and at least 90 days, with a warning that names its
replacement. The owner approved this wording. [docs/compatibility.md](../compatibility.md) states
it in full, with what is not promised.

It is held by a fixture per published release, written by that release's own binaries and kept in
`crates/store/tests/fixtures/releases/`. A published release's fixture is not remade: a test that
fails on it is fixed in the code, by a migration or an alias.

A hand-written database or configuration was not used instead: it would show what this build
believes an old release wrote, not what it did write.
