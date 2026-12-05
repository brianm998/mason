# 1629: the agy adapter is built on assumed shapes and says so

Status: accepted (task 1638).

Decision: the Antigravity adapter was written without the CLI or a login. Its flags, stream events and `agy usage` shape follow Gemini CLI's documented `stream-json` (the CLI `agy` replaced) and are marked unverified in the module, the fixtures and docs/stages/s1639.md. `probe_usage` only reads fields it knows and returns nothing otherwise. Resume is not offered (`caps.resume = false`); a resumed step restarts with the note in the prompt. The account is `free` billing only, with no overage.

Why: a usage window that was never seen must not be invented, and a failed guess costs one failed step that holds, not a wrong figure. Offering nothing the CLI was not seen doing keeps the runner's own paths in charge.

Consequence: the real-run criteria of task 1638 are open until the owner signs in and records fixtures with `mason provider test --record`. The registry test that every adapter lists efforts now exempts `agy`, whose CLI has none.
