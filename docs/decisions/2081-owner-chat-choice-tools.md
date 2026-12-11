# 2081: Owner-chat question cards are a MASON tool stored as a transcript row

Status: accepted (task #2263)

Every owner-chat agent gets `offer_choices` and `suggest_reply` as MASON contract tools rather than
relying on a provider's own question tool: Claude Code's AskUserQuestion is not available under
`claude -p`, and other providers have none, so a contract tool is the provider-neutral route.

Their results are transcript rows (`choices`, `suggestion`) with JSON meta, not a separate table or
endpoint. Rows already carry kind and meta, are pushed to every client, survive restarts, and an
older client draws an unknown kind as a notice, so the `choices` text is written to be readable on
its own. The answer is an ordinary owner message, optionally tagged `{"answers": <row id>}`; the
daemon needs no answer endpoint and keeps no "answered" state. A card is answerable until the next
owner row, which the clients work out from the transcript.

Suggestions are left out of the replayed transcript: they are a hint for the owner's message box,
not something either side said. The rule "with no `suggest_reply`, the recommended option is the
suggestion" lives in the clients and in the tool's description, not in a stored row, so it never
duplicates data.

Non-owner sessions that reuse `StepKind::Chat` (release notes, health fix, conflict agent, eval
grader) narrow their tools to none, so the tools are only offered where an owner can answer.
