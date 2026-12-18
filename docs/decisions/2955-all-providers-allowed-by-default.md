# 2955: Every provider is allowed for every project unless denied

Status: accepted

Decision: a project with no `agents` key may use every registered adapter except those in
`agents_deny`, default first (`provider`, else daemon.toml `[agents] default`, else `claude`).
`agents` stays an explicit narrowing and keeps the `agents_ack` check. An adapter with no account
in providers.toml is skipped for a default-set project (noted by `mason doctor`); in an explicit
`agents` list it is still an error. The owner approved on 2026-12-17 that adapters included only
by the default set need no guard-hook acknowledgement; they run under their OS sandbox.
Evidence: tests named in docs/stages/s3202.md.
