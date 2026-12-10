# 1707: The LLM spend policy is a daemon input to the pure selection

Status: accepted (task 1642).

The provider proxy chooses an account by priority. The owner wants one switch between speed
(use every account) and spending (never start a session that costs extra).

Decision: `proxy::Policy` is an input of `select` (a field of `Request`), and whether an
account's next session costs extra is a flag in `AccountState`, worked out by the daemon from
`proxy::costs_extra` and the usage it already keeps. The daemon-wide policy comes from
`daemon.toml` `[llm] policy`, is changed by `mason llm policy` and kept in `<data dir>/llm-policy`
(a run-time choice beats the file after a restart, so the owner's last word stands); a project's
`llm_policy` wins over both. The default is `spending`, the choice that cannot cost money by
surprise.

A project pinned to one account (`account = "x"`) has made the owner's choice itself: the
policy only decides among the accounts the proxy may pick, so a pinned account is used under
either policy. Without this every existing project pinned to an `api` account stopped starting
sessions once the default became `spending` (an earlier round of this task went red on exactly
that: the api-budget, usage and scheduling tests and the s56 exit test waited for ever).

Rejected: writing the run-time choice back into `daemon.toml` (the file is the owner's, and the
daemon does not edit it elsewhere).

Renamed by decision 2004 (task 2187): `spending` is now fiscal restraint, written
`fiscal-restraint`; the old name still reads.
