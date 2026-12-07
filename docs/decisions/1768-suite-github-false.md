# 1768: A suite key that rules GitHub out

Status: accepted (task 1993).

A suite has `github = false` (default true). Placement then treats it as node-or-local: a usable node
takes it under the project's mode; with none it runs on this Mac, never on GitHub. This covers
`decide`, the sticky `keep_or_move`, the forced-test override in `remote::executor_for`, and the
stay-off wait in `suites.rs` and `hostedcheck.rs` (a keyed suite never waits for GitHub). With
`remote = false` as well, the stricter wins and the suite runs here. The placement text says
"not on GitHub: the suite rules it out".

The key only restricts: it cannot make a suite run anywhere it could not run before.
`crates/testing/src/model.rs` is protected (verdict logic), so the new `Suite.github` field needs the
owner's approval.

Not changed: `pool_needs` and `executor_task` read a step's mode, not the suite key (as for
`remote = false`). A daemon older than this change rejects the unknown key, so update the daemon
before a definition uses it.
