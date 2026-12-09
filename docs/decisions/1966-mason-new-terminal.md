# 1966: `mason new` polls and holds no logic

Decision: `mason new` only calls the existing HTTP endpoints and prints what the daemon stores, so
the monitor and the terminal share one session. It polls `GET /sessions/{id}?after=N` as
`mason session send` does rather than opening a push stream: no new protocol surface, and a lost
connection loses nothing. The secret check is client-side and cautious (known prefixes, PEM
headers, long mixed-case alphanumerics); the daemon's own redaction stays the backstop. No trust
file or PROTECTED path changes.
