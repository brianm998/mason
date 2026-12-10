# 2029: routing picker reads GET /llm/routing separately

Decision: the Swift monitor fetches the routing mode with `GET /llm/routing` whenever it refreshes
providers, rather than expecting it in `GET /providers`, which does not carry it. An older daemon
without the route leaves the mode empty and the control hidden. The picker sends
`{"routing": "<preferred-always|preferred-normally|preferred|balanced>"}` and shows any refusal in
the existing provider notice.
