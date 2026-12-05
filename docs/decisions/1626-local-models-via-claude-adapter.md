# 1626: local models are a Claude account with a `server`, not a new adapter

Status: accepted (task 1635).

Decision: a `claude` account that names `server`, `endpoint` and `model` is a local model account.
The Claude adapter points the CLI at the endpoint with a placeholder token and strips inherited
Anthropic logins; the daemon asks the server before admitting a session and holds the account as an
`outage` when it does not answer. `server` (not `endpoint` alone) switches this on, so an account
with an endpoint and no `server` keeps the s1626 behaviour.

Why: servers that speak the Messages API need no new adapter, and the hold machinery already waits
without charging time. Probing before the session (a cheap HTTP request) avoids spending a session
to learn the server is down.

Consequences: `https` endpoints are refused for these accounts; the allowlist gains one `host:port`
per session; a local account has a single model, so the retry ladder's escalation is not applied.
