# 1628: the opencode adapter

Status: accepted (task 1637).

Decision: one `opencode` adapter serves every backend opencode supports; the backend and model are the account's `provider/model`, and credentials stay in opencode's own login. Configuration is passed through `OPENCODE_CONFIG_CONTENT` with an empty `XDG_CONFIG_HOME`, so the contract's MCP bridge is the only MCP server and the owner's other servers cannot leak into a MASON session. Read-only steps deny `edit` and `bash`. Only opencode 1.x is accepted.

Why: a per-backend adapter would repeat the same parsing four times, and free tiers are small, so the point is reading their refusals: a 429 becomes a usage-limit hold with the reset the headers or text give.

Consequence: everything about the real CLI is from memory until a recorded run replaces the fixtures (docs/stages/s1638.md lists what was not verified). No protected path changed.
