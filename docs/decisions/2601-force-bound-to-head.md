# 2601 — Scope Force to one task submission

The owner authorizes a specific task head for a limited time. Prefer the head captured on
entry to landing, including while a batch runs. Otherwise read the accepted submission from
`change.json`. A branch can move before its next submission, so it cannot supply this value.
A missing head gives HTTP 409. The default lifetime is 24 hours.

Only a singleton force batch can bypass verification and a freeze. A live mark during
verification stops the current assembly and returns its members through the existing yield
path. The queue separates the forced task and builds a fresh assembly for the rest. This
costs another assembly but keeps the debt and bypass confined to the owner's chosen task.
The engine rechecks the binding before promotion. Old rows, mismatched heads and expired
marks cannot authorize a bypass. Queue cleanup preserves a concurrent renewal.

Retry and send-back revoke Force in the same transaction as the event, including when the
next attempt uses the same commit. A hold retains the original deadline.
