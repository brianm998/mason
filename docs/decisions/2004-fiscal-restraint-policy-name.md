# 2004: The spend policy is called fiscal restraint; `spending` stays a read-only alias

Status: accepted (task 2187).

The policy that never starts a session costing extra money was named `spending` (decision 1707),
which says the opposite of what it does. The owner wants it called fiscal restraint.

Decision: the written name is `fiscal-restraint` (hyphenated like other CLI values; `speed` is
unchanged). `Policy::parse` keeps reading `spending`, and `fiscal_restraint` for TOML habit, as
fiscal restraint, because the name is stored in places MASON does not rewrite: the owner's
`daemon.toml` and project files, `<data dir>/llm-policy`, recorded `llm_policy` interventions,
and requests from monitors built before the change. Anything MASON writes uses only the new
name, so the alias is never spread further. The Project page's choice list shows only the two
current names; a set of `spending` through it is normalised rather than refused, so an older
client's switch still works.

Rejected: refusing `spending` (would break existing config files on the next start), and
rewriting the owner's files to the new name (the daemon does not edit `daemon.toml`, as 1707 says).
