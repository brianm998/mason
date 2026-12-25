# 3639: A project's preferred provider is tried first

Status: accepted

Decision: when a project states a preference (`provider`, or the first entry of an explicit
`agents`), the provider proxy tries that adapter's accounts first, in the owner's `priority`
order, then the other allowed accounts in the same order. "Preferred" means tried first, not
"only": `agents_deny` is how to say "only" (or a one-entry `agents`). A project that states
neither keeps the owner's order, also when daemon.toml has `[agents] default`. `account`,
`accounts` and a resumed session still restrict the choice first. The routing modes keep their
rules; only which account counts as first changes.

Why: since decision 2955 every provider is allowed unless denied, so the owner's order across
all projects overrode the project's own choice.
